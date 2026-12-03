//! Owned transport stand-in. It records image identities and RPCs, never proves
//! that Docker built or ran an image; build_layer3 supplies that evidence.

use ployz_build::{
    Output,
    remote::{self, Event, Input, Outcome},
};
use ployz_core::{MachineId, MachineImages, OpaquePayload, PullImageFromMachineRequest};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};

#[derive(Default)]
pub struct BuildFixture {
    pub terminal: Mutex<Option<Outcome>>,
    pub platforms: Mutex<Option<Vec<String>>>,
    pub workers: Mutex<BTreeMap<MachineId, Vec<String>>>,
    /// What a Machine's capability check fails with, as raw worker output.
    pub check_failures: Mutex<BTreeMap<MachineId, String>>,
    pub check_blockers: Mutex<BTreeMap<MachineId, ployz_build::remote::BuildBlocker>>,
    pub definitions: Mutex<Vec<remote::Definition>>,
    /// Every Build and BuildFree call the Machine received, capability checks included.
    pub calls: std::sync::atomic::AtomicUsize,
    pub stores: Mutex<BTreeMap<MachineId, MachineImages>>,
    /// Every Machine asked to list its images, in arrival order.
    pub listed: Mutex<Vec<MachineId>>,
    pub opened: Mutex<Vec<MachineId>>,
    pub pulls: Mutex<Vec<(MachineId, PullImageFromMachineRequest)>>,
    pub pull_failures: Mutex<BTreeMap<MachineId, ployz_core::RpcError>>,
    /// Every peer pull waits here before it answers.
    pub pull_gate: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    /// A peer pull into one of these Machines answers only once its Notify fires.
    pub pull_holds: Mutex<BTreeMap<MachineId, Arc<tokio::sync::Notify>>>,
    /// Machines that answer a question about a peer pull's transfer, at once, that every
    /// layer was received. Every other Machine predates the question.
    pub reports_sent: Mutex<std::collections::BTreeSet<MachineId>>,
    /// Keep every Build waiting in the daemon queue until its client leaves.
    pub hold_in_queue: std::sync::atomic::AtomicBool,
}

impl BuildFixture {
    pub fn images(&self, machine: MachineId) -> MachineImages {
        self.stores
            .lock()
            .unwrap()
            .get(&machine)
            .cloned()
            .unwrap_or(MachineImages {
                containerd_store: true,
                images: Vec::new(),
                docker_root: None,
            })
    }

    pub fn open(&self, machine: &ployz_core::Machine) -> ployz_core::ImageIngestOpened {
        self.opened.lock().unwrap().push(machine.id);
        ployz_core::ImageIngestOpened {
            destination: ployz_core::ImageIngestDestination {
                management_address: machine.management_address(),
                port: ployz_core::UNREGISTRY_PORT,
            },
        }
    }

    pub fn pull(
        &self,
        machine: MachineId,
        pull: PullImageFromMachineRequest,
    ) -> ployz_core::RpcResponse {
        let failure = self.pull_failures.lock().unwrap().get(&machine).cloned();
        if failure.is_none() {
            // The destination now holds exactly the requested variant, as a
            // real pull of one platform leaves it: identity intact, other
            // variants absent.
            let (repo_tags, id) = match ployz_core::ImageRef::new(pull.pull.image()).digest {
                Some(digest) => (
                    pull.pull.tag().into_iter().map(str::to_owned).collect(),
                    digest.to_owned(),
                ),
                None => (
                    vec![pull.pull.image().to_owned()],
                    format!("sha256:{}", "f".repeat(64)),
                ),
            };
            let mut stores = self.stores.lock().unwrap();
            let store = stores.entry(machine).or_insert(MachineImages {
                containerd_store: true,
                images: Vec::new(),
                docker_root: None,
            });
            let platforms = vec![pull.platform.clone()];
            match store.images.iter_mut().find(|stored| stored.id == id) {
                Some(stored) => {
                    stored.platforms.extend(platforms);
                    stored.repo_tags.extend(repo_tags);
                }
                None => store.images.push(ployz_core::ImageSummary {
                    id,
                    repo_tags,
                    created: 0,
                    size: 1,
                    containers: 0,
                    platforms,
                    last_tagged: None,
                }),
            }
        }
        self.pulls.lock().unwrap().push((machine, pull));
        failure.map_or_else(
            || ployz_core::RpcResponse::from(ployz_core::ImagePulled::default()),
            ployz_core::RpcResponse::from,
        )
    }

    #[expect(
        clippy::result_large_err,
        reason = "tonic::Status is the RPC error type"
    )]
    pub fn stream(
        self: Arc<Self>,
        request: Request<tonic::Streaming<OpaquePayload>>,
    ) -> Result<Response<ReceiverStream<Result<OpaquePayload, Status>>>, Status> {
        self.serve(request, false)
    }

    /// A Free Build's stream: its images load under no name, each with a receipt.
    #[expect(
        clippy::result_large_err,
        reason = "tonic::Status is the RPC error type"
    )]
    pub fn stream_free(
        self: Arc<Self>,
        request: Request<tonic::Streaming<OpaquePayload>>,
    ) -> Result<Response<ReceiverStream<Result<OpaquePayload, Status>>>, Status> {
        self.serve(request, true)
    }

    #[expect(
        clippy::result_large_err,
        reason = "tonic::Status is the RPC error type"
    )]
    fn serve(
        self: Arc<Self>,
        request: Request<tonic::Streaming<OpaquePayload>>,
        free: bool,
    ) -> Result<Response<ReceiverStream<Result<OpaquePayload, Status>>>, Status> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let machine_id =
            MachineId::parse(request.metadata().get("machine").unwrap().to_str().unwrap())
                .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let (sender, receiver) = mpsc::channel(2);
        tokio::spawn(async move {
            let mut request = request.into_inner();
            let frame = remote::decode(&request.message().await.unwrap().unwrap()).unwrap();
            if let Input::Check(targets) = frame {
                let workers = self
                    .workers
                    .lock()
                    .unwrap()
                    .get(&machine_id)
                    .cloned()
                    .unwrap_or_else(|| vec!["linux/amd64".into()]);
                let unsupported = targets
                    .iter()
                    .flat_map(|target| &target.platforms)
                    .find(|platform| !workers.contains(platform));
                let failure = self
                    .check_failures
                    .lock()
                    .unwrap()
                    .get(&machine_id)
                    .cloned()
                    .or_else(|| {
                        unsupported.map(|platform| {
                            format!("the running BuildKit worker cannot build {platform}")
                        })
                    });
                let outcome =
                    failure.map_or(Outcome::CapabilitiesChecked { machine_id }, |message| {
                        Outcome::Failed {
                            stage: ployz_build::Stage::Preparation,
                            message,
                            work: Default::default(),
                            blocker: self
                                .check_blockers
                                .lock()
                                .unwrap()
                                .get(&machine_id)
                                .copied(),
                        }
                    });
                sender
                    .send(Ok(remote::encode(&Event::Admitted {
                        machine_id,
                        active_timeout: ployz_build::EXECUTION_TIMEOUT,
                    })
                    .unwrap()))
                    .await
                    .unwrap();
                sender
                    .send(Ok(remote::encode(&Event::Finished(outcome)).unwrap()))
                    .await
                    .unwrap();
                return;
            }
            let Input::Start(definition) = frame else {
                panic!("expected Build definition");
            };
            if self.hold_in_queue.load(std::sync::atomic::Ordering::SeqCst) {
                sender
                    .send(Ok(remote::encode(&Event::Progress(
                        ployz_build::Progress::Stage(ployz_build::Stage::Queued),
                    ))
                    .unwrap()))
                    .await
                    .unwrap();
                while let Ok(Some(_)) = request.message().await {}
                return;
            }
            let offset = {
                let mut definitions = self.definitions.lock().unwrap();
                let offset = definitions
                    .iter()
                    .map(|definition| definition.targets.len())
                    .sum::<usize>();
                definitions.push(definition.clone());
                offset
            };
            sender
                .send(Ok(remote::encode(&Event::Admitted {
                    machine_id,
                    active_timeout: ployz_build::EXECUTION_TIMEOUT,
                })
                .unwrap()))
                .await
                .unwrap();
            let mut upload = if free {
                remote::Upload::free()
            } else {
                remote::Upload::new()
            }
            .unwrap();
            loop {
                let payload = request.message().await.unwrap().unwrap();
                let frame: Input = remote::decode(&payload).unwrap();
                let finish = matches!(frame, Input::Finish);
                if let Err(error) = upload.accept(frame) {
                    let refused = Outcome::Failed {
                        stage: ployz_build::Stage::Upload,
                        message: format!("Build receiver stopped; {error}"),
                        work: Default::default(),
                        blocker: None,
                    };
                    let _ = sender
                        .send(Ok(remote::encode(&Event::Finished(refused)).unwrap()))
                        .await;
                    return;
                }
                if finish {
                    break;
                }
            }
            let terminal = self.terminal.lock().unwrap().clone();
            let outcome = terminal.unwrap_or_else(|| match definition.output {
                Output::Validate => Outcome::Validated { machine_id },
                Output::Registry => Outcome::Published { machine_id },
                Output::Load => {
                    let images = definition
                        .targets
                        .iter()
                        .enumerate()
                        .map(|(index, _)| ployz_build::BuiltImage {
                            reference: match offset + index + 1 {
                                digit @ 1..=9 => format!("sha256:{}", digit.to_string().repeat(64)),
                                count => format!("sha256:{count:064x}"),
                            },
                            tags: if free {
                                Vec::new()
                            } else {
                                vec!["registry.invalid/shared:latest".into()]
                            },
                            platforms: self
                                .platforms
                                .lock()
                                .unwrap()
                                .clone()
                                .unwrap_or_else(|| vec!["linux/amd64".into()]),
                            location: "unix:///var/run/docker.sock".into(),
                        })
                        .collect::<Vec<_>>();
                    let mut stores = self.stores.lock().unwrap();
                    let store = stores.entry(machine_id).or_insert(MachineImages {
                        containerd_store: true,
                        images: Vec::new(),
                        docker_root: None,
                    });
                    // Keep content after another Build overwrites the requested tag.
                    for stored in &mut store.images {
                        stored.repo_tags.clear();
                    }
                    store
                        .images
                        .extend(images.iter().map(|image| ployz_core::ImageSummary {
                            id: image.reference.clone(),
                            repo_tags: image.tags.clone(),
                            created: 0,
                            size: 1,
                            containers: 0,
                            platforms: image.platforms.clone(),
                            last_tagged: None,
                        }));
                    if free {
                        let images = images
                            .into_iter()
                            .map(|image| remote::FreeImage {
                                receipt: ployz_core::FreeReceipt {
                                    image: ployz_core::ImageDigest::parse(&image.reference)
                                        .unwrap(),
                                    mac: serde_json::from_value(serde_json::json!("0".repeat(64)))
                                        .unwrap(),
                                },
                                image,
                            })
                            .collect();
                        Outcome::FreeImages { machine_id, images }
                    } else {
                        Outcome::Images { machine_id, images }
                    }
                }
            });
            let _ = sender
                .send(Ok(remote::encode(&Event::Finished(outcome)).unwrap()))
                .await;
        });
        Ok(Response::new(ReceiverStream::new(receiver)))
    }
}
