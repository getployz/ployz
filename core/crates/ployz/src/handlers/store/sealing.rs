//! Seals a write's new secrets and registry logins in this CLI when the write goes
//! through Cloud. A login is sealed for a registry the person names: the image the
//! same write sets, `--registry`, or the image Cloud names once they say yes, never
//! Cloud's word alone. Cloud says whether it does and to which key, asked once per command and only for
//! a write that carries plain text; the Store says where each secret lands. The key is
//! sealed to only when it is the one this computer pinned for the Organization, and a
//! secret's plain text never goes to Cloud. The in-process Store seals every secret itself.

use std::collections::BTreeMap;

use ployz_core::{
    Hint, RpcErrorCode, SealedIdentity, SealingPublicKey, ServiceName, UppercaseHost,
    image_registry, is_image_reference, login_host, seal_login, seal_value,
};
use ployz_store::{
    Ask as _, Batch, BatchCommand, Edit, EnvironmentSummary, SealingService, SealingTargetsQuery,
    SealingTargetsView, SecretValue, SyncChanges, View,
};
use serde::Deserialize;
use uuid::Uuid;

use super::super::config_path;
use super::{Backend, Error, Store};
use crate::cloud;
use crate::cloud::account::StoreCallError;
use crate::sealing_pin::{self, Pins};
use crate::ui;

/// What Cloud answers about sealing one write's secrets.
#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Sealing {
    /// The Organization seals in the Store, as a Cloud from before sealing on the client
    /// says. The CLI never sends it a secret's plain text.
    Off,
    /// It seals on the client, but no Server holds a Sealing Key yet.
    #[serde(rename_all = "camelCase")]
    NoServer {
        /// A Server awaits `ployz recover`. Absent from a Cloud before 0.3.10.
        #[serde(default)]
        awaits_recovery: bool,
    },
    /// It seals on the client, to this key, and the write's secrets land here.
    #[serde(rename_all = "camelCase")]
    Ready {
        public_key: SealingPublicKey,
        targets: Box<View>,
    },
}

impl Backend {
    /// What Cloud answers about sealing `query`'s secrets; None for the in-process Store,
    /// which seals every secret itself.
    fn sealing(&self, query: &SealingTargetsQuery) -> Result<Option<Sealing>, StoreCallError> {
        let Self::Cloud(runtime, credential) = self else {
            return Ok(None);
        };
        let answer = runtime.block_on(cloud::account::sealing(credential, query))?;
        // A Cloud without the route predates sealing on the client, as one answering Off does.
        Ok(Some(answer.unwrap_or(Sealing::Off)))
    }
}

impl Store<'_> {
    /// `edit` with each new secret's plain text sealed for the Service it sets, when it
    /// goes through Cloud. `fail` maps what Cloud or the Store
    /// refuses, as it maps the write's own refusal.
    ///
    /// # Errors
    /// `conflict` when the Organization has no Server, or Cloud's key isn't the one this
    /// computer pinned; `unsupported` when Cloud offers no key; what Cloud or the Store
    /// refused, the text included.
    pub(crate) fn seal_edit(
        &self,
        mut edit: Edit,
        registry: Option<&str>,
        fail: impl Fn(StoreCallError) -> Error,
    ) -> Result<Edit, Error> {
        let refused = |error| fail(StoreCallError::Refused(error));
        // A login this CLI can't read is refused here, so its text never leaves.
        let logins = edit.carries_plaintext_login().map_err(refused)?;
        if !edit.carries_plaintext_secret() && !edit.carries_generated_secret() && !logins {
            return Ok(edit);
        }
        let query = SealingTargetsQuery::Edit {
            environment: edit.environment.clone(),
        };
        let Some((recipient, targets)) = self.ready(&query, &fail)? else {
            return Ok(edit);
        };
        let SealingTargetsView::Edit {
            organization,
            environment,
            services,
        } = targets
        else {
            return Err(unexpected("an Edit's targets"));
        };
        let environment_id = bound(&environment)?;
        let created_images = BTreeMap::new();
        let context = SealingContext {
            recipient: &recipient,
            organization: &organization,
            environment_id,
            environment: &environment,
            services: &services,
            created_images: &created_images,
        };
        seal_edit_in(&mut edit, &context, registry, &refused)?;
        Ok(edit)
    }

    /// `batch` with every plaintext secret, generated secret, and plaintext registry
    /// login inside its [`BatchCommand::Edit`] commands sealed client-side, when it goes
    /// through Cloud. Fetches [`SealingTargetsQuery::Edit`] at most once per call and
    /// binds newly created Services from [`BatchCommand::CreateService`] to their
    /// pre-minted IDs.
    ///
    /// # Errors
    /// As [`Self::seal_edit`].
    pub(crate) fn seal_batch(
        &self,
        mut batch: Batch,
        fail: impl Fn(StoreCallError) -> Error,
    ) -> Result<Batch, Error> {
        let refused = |error| fail(StoreCallError::Refused(error));
        let mut needs_sealing = false;
        for command in &batch.commands {
            let BatchCommand::Edit(edit) = command else {
                continue;
            };
            // Check every Edit's logins before returning or querying, so malformed logins
            // never leave this computer.
            let logins = edit.carries_plaintext_login().map_err(&refused)?;
            if edit.carries_plaintext_secret() || edit.carries_generated_secret() || logins {
                needs_sealing = true;
            }
        }
        if !needs_sealing {
            return Ok(batch);
        }
        let query = SealingTargetsQuery::Edit {
            environment: batch.environment.clone(),
        };
        let Some((recipient, targets)) = self.ready(&query, &fail)? else {
            return Ok(batch);
        };
        let SealingTargetsView::Edit {
            organization,
            environment,
            mut services,
        } = targets
        else {
            return Err(unexpected("an Edit's targets"));
        };
        let environment_id = bound(&environment)?;
        let mut created_images = BTreeMap::new();
        for command in &mut batch.commands {
            match command {
                BatchCommand::CreateService(create) => {
                    let entry = SealingService {
                        name: create.name.clone(),
                        service: Uuid::parse_str(create.id.as_str()).ok(),
                        image: None,
                        variables: Vec::new(),
                    };
                    if let Some(existing) = services
                        .iter_mut()
                        .find(|target| target.name == create.name)
                    {
                        *existing = entry;
                    } else {
                        services.push(entry);
                    }
                    if let Some(image) = &create.image {
                        created_images.insert(create.name.clone(), image.clone());
                    } else {
                        created_images.remove(&create.name);
                    }
                }
                BatchCommand::Edit(edit) => {
                    let context = SealingContext {
                        recipient: &recipient,
                        organization: &organization,
                        environment_id,
                        environment: &environment,
                        services: &services,
                        created_images: &created_images,
                    };
                    seal_edit_in(edit, &context, None, &refused)?;
                }
                BatchCommand::CreateVolume(_)
                | BatchCommand::StageMove(_)
                | BatchCommand::RestoreVolume(_)
                | BatchCommand::CreateConfig(_)
                | BatchCommand::PutConfigFile(_)
                | BatchCommand::RemoveConfigFile(_)
                | BatchCommand::RenameConfig(_)
                | BatchCommand::DeleteConfig(_)
                | BatchCommand::AttachConfig(_)
                | BatchCommand::DetachConfig(_)
                | BatchCommand::AddDomain(_)
                | BatchCommand::Discard(_)
                | BatchCommand::RemoveService(_)
                | BatchCommand::RemoveVolume(_)
                | BatchCommand::RecordApplied(_) => {}
            }
        }
        Ok(batch)
    }

    /// `request` with each plain-text value sealed for the receiver's Service its row
    /// lands in, when it goes through Cloud. `fail` maps what Cloud or
    /// the Store refuses, as it maps the write's own refusal.
    ///
    /// # Errors
    /// As [`Self::seal_edit`].
    pub(crate) fn seal_sync_values(
        &self,
        mut request: SyncChanges,
        fail: impl Fn(StoreCallError) -> Error,
    ) -> Result<SyncChanges, Error> {
        let rows: Vec<_> = request
            .values
            .iter()
            .filter(|(_, value)| matches!(value, SecretValue::Text(_)))
            .map(|(asked, _)| asked.clone())
            .collect();
        if rows.is_empty() {
            return Ok(request);
        }
        let query = SealingTargetsQuery::Sync {
            from: request.from.clone(),
            into: request.into.clone(),
            rows,
        };
        let Some((recipient, targets)) = self.ready(&query, &fail)? else {
            return Ok(request);
        };
        let SealingTargetsView::Sync {
            organization,
            into,
            values: targets,
            ..
        } = targets
        else {
            return Err(unexpected("a Sync's targets"));
        };
        let environment = bound(&into)?;
        for (asked, value) in &mut request.values {
            let SecretValue::Text(plaintext) = value else {
                continue;
            };
            let Some(target) = targets.iter().find(|target| &target.asked == asked) else {
                return Err(unexpected(&format!("where {asked} lands")));
            };
            let identity = SealedIdentity {
                organization: organization.clone(),
                environment,
                service: target.service,
            };
            let plaintext = target
                .admit(plaintext)
                .map_err(|error| fail(StoreCallError::Refused(error)))?;
            *value =
                SecretValue::ClientSealed(seal(&recipient, &identity, &target.key, plaintext)?);
        }
        Ok(request)
    }

    /// The key to seal to and where `query`'s secrets land; `None` when the Store seals.
    /// Cloud's key counts only when it is the one pinned for the Organization it names.
    fn ready(
        &self,
        query: &SealingTargetsQuery,
        fail: impl Fn(StoreCallError) -> Error,
    ) -> Result<Option<(SealingPublicKey, SealingTargetsView)>, Error> {
        match self.backend.sealing(query).map_err(&fail)? {
            None => Ok(None),
            Some(Sealing::Off) => Err(Error::coded(
                RpcErrorCode::Unsupported,
                "Ployz Cloud offered no key to seal this secret to on your computer, so nothing \
                 was sent. If you host Ployz Cloud yourself, update it.",
            )),
            Some(Sealing::NoServer {
                awaits_recovery: true,
            }) => Err(Error::conflict(
                // Cloud learns of a recover from the Server's next report, a few seconds later.
                "Your server needs the Sealing Key back before it can take sealed values. \
                 If you just ran ployz recover, try again in a few seconds.",
            )
            .hint(Hint::Next("sudo ployz recover".into()))),
            Some(Sealing::NoServer {
                awaits_recovery: false,
            }) => Err(Error::conflict("Sealed values need a server.")
                .hint(Hint::Next("ployz server add".into()))),
            Some(Sealing::Ready {
                public_key,
                targets,
            }) => {
                let targets = SealingTargetsQuery::view(*targets)
                    .map_err(|error| fail(StoreCallError::Refused(error)))?;
                let (SealingTargetsView::Edit { organization, .. }
                | SealingTargetsView::Sync { organization, .. }) = &targets;
                let pin = Pins::beside(&config_path(self.matches)?).get(organization)?;
                Ok(Some((
                    sealing_pin::check(pin.as_ref(), public_key)?,
                    targets,
                )))
            }
        }
    }
}

struct SealingContext<'a> {
    recipient: &'a SealingPublicKey,
    organization: &'a str,
    environment_id: Uuid,
    environment: &'a EnvironmentSummary,
    services: &'a [SealingService],
    created_images: &'a BTreeMap<ServiceName, String>,
}

fn seal_edit_in(
    edit: &mut Edit,
    context: &SealingContext<'_>,
    registry: Option<&str>,
    refused: &impl Fn(ployz_core::RpcError) -> Error,
) -> Result<(), Error> {
    edit.map_plaintext_secrets(refused, |secret| {
        let service = SealingService::bind(
            context.services,
            context.environment,
            secret.service(),
            secret.key(),
        )
        .map_err(refused)?;
        let identity = SealedIdentity {
            organization: context.organization.to_owned(),
            environment: context.environment_id,
            service,
        };
        let plaintext = secret.admit().map_err(refused)?;
        let key = SealingService::spelling(context.services, secret.service(), secret.key());
        seal(context.recipient, &identity, key, plaintext).map(Some)
    })?;
    edit.map_generated_secrets(refused, |secret| {
        let service = SealingService::bind(
            context.services,
            context.environment,
            secret.service(),
            secret.key(),
        )
        .map_err(refused)?;
        let identity = SealedIdentity {
            organization: context.organization.to_owned(),
            environment: context.environment_id,
            service,
        };
        let made = secret.generate().map_err(refused)?;
        let key = SealingService::spelling(context.services, secret.service(), secret.key());
        let sealed = seal(context.recipient, &identity, key, &made.secret)?;
        Ok(Some(ployz_store::SealedGenerated {
            sealed,
            public: made.public,
        }))
    })?;
    edit.map_plaintext_logins(refused, |service, set, login| {
        // Docker sends a login only with a username, so one without would pull as
        // if there were none.
        if login.username.is_none() {
            return Err(Error::usage(format!(
                "{service}.registryCredential needs a username: \
                 set {service}.registryCredential --secret --username octo"
            )));
        }
        let set = set.or_else(|| context.created_images.get(service).map(String::as_str));
        let named = context
            .services
            .iter()
            .find(|target| &target.name == service)
            .and_then(|target| target.image.as_deref());
        let host = login_host_for(service, set, registry, named)?;
        seal_login(context.recipient, &host, &login).map_err(|error| {
            Error::caused(
                RpcErrorCode::Internal,
                format!("{service}.registryCredential: could not seal the credentials"),
                error,
            )
        })
    })
}

/// The registry host to seal `service`'s login for: that of `set`, the image this edit
/// sets, or `registry`, from `--registry`. Otherwise that of `named`, the image Cloud
/// says `service` runs, once the person at the terminal says yes: Cloud alone never
/// chooses where a token goes.
fn login_host_for(
    service: &ServiceName,
    set: Option<&str>,
    registry: Option<&str>,
    named: Option<&str>,
) -> Result<String, Error> {
    let path = format!("{service}.registryCredential");
    let host_of = |image: &str| {
        login_host(image)
            .map(str::to_owned)
            .map_err(|error| unreadable_host(&path, error))
    };
    let registry = registry
        .map(|host| match image_registry(&format!("{host}/image")) {
            Some(first) if first == host => host_of(&format!("{host}/image")),
            Some(_) | None => Err(Error::usage(format!(
                "--registry takes a registry host, like ghcr.io or registry.example.com:5000, not {host}."
            ))),
        })
        .transpose()?;
    if let Some(image) = set {
        let host = host_of(image)?;
        return match registry {
            Some(registry) if registry != host => Err(Error::usage(format!(
                "{path}: the image is on {host}, not {registry}."
            ))),
            Some(_) | None => Ok(host),
        };
    }
    if let Some(registry) = registry {
        return Ok(registry);
    }
    let (host, question) = named_host(service, named)?;
    ui::confirm(
        &question,
        |why| {
            Error::choice_required(format!(
                "{path}: name the registry these credentials are for, like --registry ghcr.io. \
                 Ployz can't ask, as {why}."
            ))
        },
        "Cancelled. Nothing sent.",
    )?;
    Ok(host)
}

/// A registry no login can be sealed for as written, with why as its cause.
fn unreadable_host(path: &str, error: UppercaseHost) -> Error {
    Error::caused(
        RpcErrorCode::InvalidArgument,
        format!("{path}: can't seal a login for that registry."),
        error,
    )
}

/// The host of `named`, the image Cloud says `service` runs, and the question that asks
/// to seal for it. Cloud's text is shown only as the host a whole image reference
/// yields, so it can't hide where the token goes, such as behind terminal escapes.
fn named_host(service: &ServiceName, named: Option<&str>) -> Result<(String, String), Error> {
    let path = format!("{service}.registryCredential");
    let image = named.ok_or_else(|| {
        Error::usage(format!(
            "{path}: only an image service takes registry credentials."
        ))
    })?;
    if !is_image_reference(image) {
        return Err(Error::usage(format!(
            "{path}: Ployz Cloud named an image this CLI can't read, so nothing was sent. \
             Name the registry, like --registry ghcr.io."
        )));
    }
    let host = login_host(image).map_err(|error| unreadable_host(&path, error))?;
    let question = format!("Seal {service}'s registry credentials for {host}?");
    Ok((host.to_owned(), question))
}

fn seal(
    recipient: &SealingPublicKey,
    identity: &SealedIdentity,
    key: &str,
    plaintext: &str,
) -> Result<ployz_core::config::ClientSealedValue, Error> {
    seal_value(recipient, identity, key, plaintext).map_err(|error| {
        Error::caused(
            RpcErrorCode::Internal,
            format!("{key}: could not seal the value"),
            error,
        )
    })
}

/// The Environment's ID as a sealed value binds to it.
fn bound(environment: &EnvironmentSummary) -> Result<Uuid, Error> {
    Uuid::parse_str(environment.id.as_str()).map_err(|_| {
        Error::conflict(format!(
            "{}/{} has no ID a sealed value binds to",
            environment.project, environment.name
        ))
    })
}

fn unexpected(what: &str) -> Error {
    Error::coded(
        RpcErrorCode::Internal,
        format!("Cloud answered with something other than {what}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cloud names the image, so the question shows only the host a whole reference
    /// yields: a reply holding terminal escapes is refused, never printed.
    #[test]
    fn the_question_never_shows_text_cloud_chose() {
        let web = ServiceName::parse("web").unwrap();
        let hidden = "ghcr.io/acme/web:1\x1b[2K\revil.example/acme/web:1";
        assert!(named_host(&web, Some(hidden)).is_err());
        let (host, question) = named_host(&web, Some("ghcr.io/acme/web:1")).unwrap();
        assert_eq!(host, "ghcr.io");
        assert!(!question.contains("acme"), "{question}");
        assert!(question.chars().all(|c| !c.is_control()), "{question}");
    }

    #[test]
    fn seal_batch_seals_generated_and_plaintext_secrets_across_new_and_existing_services_in_one_round_trip()
     {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use ployz_core::Keypair;
        use ployz_core::config::{ClientSealedValue, Generator};
        use ployz_store::{
            Change, CreateService, DEFAULT_SECRET_GENERATOR, EnvironmentId, EnvironmentName,
            EnvironmentRef, ProjectName, Revision, SecretInput, ServiceLineageId, SettingPath,
        };
        use serde_json::{Value, json};

        let keypair = Keypair::generate();
        let public = keypair.public();
        let org = "org-1";
        let env_id = Uuid::parse_str("00000000-0000-4000-8000-000000000010").unwrap();
        let existing_id = Uuid::parse_str("00000000-0000-4000-8000-000000000020").unwrap();
        let created_id = Uuid::parse_str("00000000-0000-4000-8000-000000000030").unwrap();

        let queries = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&queries);
        let url = crate::cloud::account::testing::fake_cloud(move |route, _body| {
            assert_eq!(route, "POST /api/config/sealing");
            seen.fetch_add(1, Ordering::SeqCst);
            let targets = View::SealingTargets(SealingTargetsView::Edit {
                organization: org.to_owned(),
                environment: EnvironmentSummary {
                    id: EnvironmentId::parse(env_id.to_string()).unwrap(),
                    project: ProjectName::parse("shop").unwrap(),
                    name: EnvironmentName::parse("production").unwrap(),
                    revision: Revision(1),
                },
                services: vec![SealingService {
                    name: ServiceName::parse("api").unwrap(),
                    service: Some(existing_id),
                    image: Some("ghcr.io/acme/api:1".to_owned()),
                    variables: Vec::new(),
                }],
            });
            (
                200,
                json!({
                    "state": "ready",
                    "publicKey": public,
                    "targets": targets,
                }),
            )
        });

        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.yaml");
        Pins::beside(&config)
            .set(
                org,
                sealing_pin::Pin {
                    public_key: public,
                    server: ployz_core::MachineName::parse("server-1").unwrap(),
                },
            )
            .unwrap();
        let root = crate::cli::command()
            .try_get_matches_from([
                "ployz",
                "--ployz-config",
                config.to_str().unwrap(),
                "service",
                "add",
                "db",
            ])
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let store = Store::for_test(
            Backend::Cloud(runtime, crate::cloud::account::testing::token(&url)),
            &root,
        );

        let batch = Batch {
            environment: EnvironmentRef::default(),
            commands: vec![
                BatchCommand::CreateService(CreateService {
                    id: ServiceLineageId::parse(created_id.to_string()).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse("db").unwrap(),
                    image: Some("postgres:18".to_owned()),
                    template: None,
                }),
                BatchCommand::Edit(Edit {
                    environment: EnvironmentRef::default(),
                    expect: None,
                    changes: vec![Change::Patch {
                        path: SettingPath::parse("db").unwrap(),
                        value: json!({
                            "env": {
                                "POSTGRES_PASSWORD": {
                                    "value": SecretInput::Generate(None).to_value(),
                                    "exported": true,
                                },
                                "API_TOKEN": SecretInput::Seal("super-secret-plaintext".to_owned()).to_value(),
                                "HEX_KEY": SecretInput::Generate(Some(
                                    Generator::new(64, "0-9a-f").unwrap(),
                                ))
                                .to_value(),
                            }
                        }),
                    }],
                }),
                BatchCommand::Edit(Edit {
                    environment: EnvironmentRef::default(),
                    expect: None,
                    changes: vec![
                        Change::Set {
                            path: SettingPath::parse("api.env.WEBHOOK_SECRET").unwrap(),
                            value: SecretInput::Seal("another-plaintext".to_owned()).to_value(),
                        },
                        Change::Set {
                            path: SettingPath::parse("api.env.AUTO_SECRET").unwrap(),
                            value: SecretInput::Generate(None).to_value(),
                        },
                    ],
                }),
            ],
            expect: None,
        };

        let sealed = store.seal_batch(batch, |e| store.fail(e)).unwrap();
        assert_eq!(queries.load(Ordering::SeqCst), 1);

        let wire = serde_json::to_string(&sealed).unwrap();
        assert!(!wire.contains("super-secret-plaintext"), "{wire}");
        assert!(!wire.contains("another-plaintext"), "{wire}");
        assert!(!wire.contains("\"generate\""), "{wire}");

        let open = |slot: &Value, service: Uuid| -> (String, Option<String>) {
            let mut secret = slot.get("secret").unwrap().as_object().unwrap().clone();
            let generated = secret
                .remove("generated")
                .map(|v| v.as_str().unwrap().to_owned());
            let replace = secret.remove("replace");
            if generated.is_some() {
                assert_eq!(replace, Some(json!(true)));
            } else {
                assert_eq!(replace, None);
            }
            let value: ClientSealedValue = serde_json::from_value(Value::Object(secret)).unwrap();
            let identity = SealedIdentity {
                organization: org.to_owned(),
                environment: env_id,
                service,
            };
            (keypair.open(&identity, &value).unwrap(), generated)
        };

        let Some(BatchCommand::Edit(db_edit)) = sealed.commands.get(1) else {
            panic!("expected db edit");
        };
        let Some(Change::Patch {
            value: db_patch, ..
        }) = db_edit.changes.first()
        else {
            panic!("expected db patch");
        };
        assert_eq!(
            db_patch.pointer("/env/POSTGRES_PASSWORD/exported"),
            Some(&json!(true))
        );
        let (db_pass, db_gen) = open(
            db_patch.pointer("/env/POSTGRES_PASSWORD/value").unwrap(),
            created_id,
        );
        assert_eq!(db_pass.len(), 32);
        assert!(
            db_pass.chars().all(|c| c.is_ascii_alphabetic()),
            "{db_pass}"
        );
        assert_eq!(db_gen.as_deref(), Some(DEFAULT_SECRET_GENERATOR));

        let (api_token, token_gen) = open(db_patch.pointer("/env/API_TOKEN").unwrap(), created_id);
        assert_eq!(api_token, "super-secret-plaintext");
        assert_eq!(token_gen, None);

        let (hex_key, hex_gen) = open(db_patch.pointer("/env/HEX_KEY").unwrap(), created_id);
        assert_eq!(hex_key.len(), 64);
        assert!(
            hex_key
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "{hex_key}"
        );
        assert_eq!(hex_gen.as_deref(), Some(r#"${{ secret(64, "0-9a-f") }}"#));

        let Some(BatchCommand::Edit(api_edit)) = sealed.commands.get(2) else {
            panic!("expected api edit");
        };
        let Some(Change::Set {
            value: webhook_val, ..
        }) = api_edit.changes.first()
        else {
            panic!("expected webhook set");
        };
        let (webhook, webhook_gen) = open(webhook_val, existing_id);
        assert_eq!(webhook, "another-plaintext");
        assert_eq!(webhook_gen, None);

        let Some(Change::Set {
            value: auto_val, ..
        }) = api_edit.changes.get(1)
        else {
            panic!("expected auto set");
        };
        let (auto_pass, auto_gen) = open(auto_val, existing_id);
        assert_eq!(auto_pass.len(), 32);
        assert_eq!(auto_gen.as_deref(), Some(DEFAULT_SECRET_GENERATOR));
    }

    #[test]
    fn seal_batch_skips_sealing_query_without_secrets_and_leaves_local_backend_untouched() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use ployz_store::{
            Actor, Change, ConfigStore, EnvironmentRef, OrganizationId, SealingKey, SecretInput,
            SettingPath,
        };
        use serde_json::json;

        let queries = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&queries);
        let url = crate::cloud::account::testing::fake_cloud(move |_route, _body| {
            seen.fetch_add(1, Ordering::SeqCst);
            (500, json!({ "error": "should not be called" }))
        });
        let root = crate::cli::command()
            .try_get_matches_from(["ployz", "service", "add", "web"])
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let cloud_store = Store::for_test(
            Backend::Cloud(runtime, crate::cloud::account::testing::token(&url)),
            &root,
        );

        let plain = Batch {
            environment: EnvironmentRef::default(),
            commands: vec![BatchCommand::Edit(Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("web.env.NODE_ENV").unwrap(),
                    value: json!("production"),
                }],
            })],
            expect: None,
        };
        let sealed = cloud_store
            .seal_batch(plain.clone(), |e| cloud_store.fail(e))
            .unwrap();
        assert_eq!(sealed, plain);
        assert_eq!(queries.load(Ordering::SeqCst), 0);

        // Local backend leaves generated secrets untouched for the in-process Store.
        let local_store = Store::for_test(
            Backend::Local(
                Arc::new(
                    ConfigStore::open("sqlite::memory:", SealingKey::new(&[7_u8; 32]).unwrap())
                        .unwrap(),
                ),
                Actor::system(OrganizationId::parse("local").unwrap()),
            ),
            &root,
        );
        let generated = Batch {
            environment: EnvironmentRef::default(),
            commands: vec![BatchCommand::Edit(Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("db.env.POSTGRES_PASSWORD").unwrap(),
                    value: SecretInput::Generate(None).to_value(),
                }],
            })],
            expect: None,
        };
        let local_result = local_store
            .seal_batch(generated.clone(), |e| local_store.fail(e))
            .unwrap();
        assert_eq!(local_result, generated);
    }

    #[test]
    fn seal_batch_uses_created_service_image_and_overrides_stale_cloud_lineage() {
        use ployz_core::config::ClientSealedValue;
        use ployz_core::{Keypair, SealedLogin};
        use ployz_store::{
            Change, CreateService, EnvironmentId, EnvironmentName, EnvironmentRef, ProjectName,
            Revision, SecretInput, ServiceLineageId, SettingPath,
        };
        use serde_json::{Value, json};

        let keypair = Keypair::generate();
        let public = keypair.public();
        let org = "org-1";
        let env_id = Uuid::parse_str("00000000-0000-4000-8000-000000000010").unwrap();
        let stale_api_id = Uuid::parse_str("00000000-0000-4000-8000-000000000020").unwrap();
        let fresh_api_id = Uuid::parse_str("00000000-0000-4000-8000-000000000021").unwrap();
        let app_id = Uuid::parse_str("00000000-0000-4000-8000-000000000030").unwrap();

        let url = crate::cloud::account::testing::fake_cloud(move |route, _body| {
            assert_eq!(route, "POST /api/config/sealing");
            let targets = View::SealingTargets(SealingTargetsView::Edit {
                organization: org.to_owned(),
                environment: EnvironmentSummary {
                    id: EnvironmentId::parse(env_id.to_string()).unwrap(),
                    project: ProjectName::parse("shop").unwrap(),
                    name: EnvironmentName::parse("production").unwrap(),
                    revision: Revision(1),
                },
                services: vec![SealingService {
                    name: ServiceName::parse("api").unwrap(),
                    service: Some(stale_api_id),
                    image: Some("docker.io/acme/stale:1".to_owned()),
                    variables: Vec::new(),
                }],
            });
            (
                200,
                json!({
                    "state": "ready",
                    "publicKey": public,
                    "targets": targets,
                }),
            )
        });

        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.yaml");
        Pins::beside(&config)
            .set(
                org,
                sealing_pin::Pin {
                    public_key: public,
                    server: ployz_core::MachineName::parse("server-1").unwrap(),
                },
            )
            .unwrap();
        let root = crate::cli::command()
            .try_get_matches_from([
                "ployz",
                "--json",
                "--ployz-config",
                config.to_str().unwrap(),
                "service",
                "add",
                "app",
            ])
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let store = Store::for_test(
            Backend::Cloud(runtime, crate::cloud::account::testing::token(&url)),
            &root,
        );

        let batch = Batch {
            environment: EnvironmentRef::default(),
            commands: vec![
                BatchCommand::CreateService(CreateService {
                    id: ServiceLineageId::parse(app_id.to_string()).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse("app").unwrap(),
                    image: Some("ghcr.io/acme/app:1".to_owned()),
                    template: None,
                }),
                BatchCommand::CreateService(CreateService {
                    id: ServiceLineageId::parse(fresh_api_id.to_string()).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse("api").unwrap(),
                    image: Some("ghcr.io/acme/api:2".to_owned()),
                    template: None,
                }),
                BatchCommand::Edit(Edit {
                    environment: EnvironmentRef::default(),
                    expect: None,
                    changes: vec![
                        Change::Set {
                            path: SettingPath::parse("app.registryCredential").unwrap(),
                            value: json!({ "username": "octo", "secret": "ghp_plaintext_token" }),
                        },
                        Change::Set {
                            path: SettingPath::parse("api.env.TOKEN").unwrap(),
                            value: SecretInput::Seal("fresh-api-secret".to_owned()).to_value(),
                        },
                    ],
                }),
            ],
            expect: None,
        };

        let sealed = store.seal_batch(batch, |e| store.fail(e)).unwrap();
        let wire = serde_json::to_string(&sealed).unwrap();
        assert!(!wire.contains("ghp_plaintext_token"), "{wire}");
        assert!(!wire.contains("fresh-api-secret"), "{wire}");

        let Some(BatchCommand::Edit(edit)) = sealed.commands.get(2) else {
            panic!("expected edit");
        };
        let Some(Change::Set {
            value: login_val, ..
        }) = edit.changes.first()
        else {
            panic!("expected login set");
        };
        let sealed_login: SealedLogin = serde_json::from_value(login_val.clone()).unwrap();
        assert_eq!(sealed_login.host, "ghcr.io");
        let opened_login = keypair.open_login(&sealed_login).unwrap();
        assert_eq!(opened_login.username.as_deref(), Some("octo"));
        assert_eq!(opened_login.password, "ghp_plaintext_token");

        let Some(Change::Set {
            value: token_val, ..
        }) = edit.changes.get(1)
        else {
            panic!("expected token set");
        };
        let sealed_token: ClientSealedValue = serde_json::from_value(Value::Object(
            token_val
                .get("secret")
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
        ))
        .unwrap();
        assert_eq!(
            sealed_token.value.scope,
            ployz_core::SealedScope::Service(fresh_api_id)
        );
        let fresh_identity = SealedIdentity {
            organization: org.to_owned(),
            environment: env_id,
            service: fresh_api_id,
        };
        assert_eq!(
            keypair.open(&fresh_identity, &sealed_token).as_deref(),
            Some("fresh-api-secret")
        );
    }
}
