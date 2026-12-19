use super::*;
use ployz_core::{DockerVolumeName, Namespace};
use ployzd_core::storage::test_support::FakePlugin;
use ployzd_core::volume_copy::PREVIEW_CLOSE_ROUTE;

impl Fleet {
    fn with_plugin(&self, index: usize, plugin: &FakePlugin) -> MachineService {
        let directory = self.dir.join(format!("plugin-{}", MachineId::random()));
        std::fs::create_dir_all(&directory).unwrap();
        let (socket, _server) = plugin.serve(&directory);
        self.node(index).service.clone().with_volume_plugin(socket)
    }
}

/// A preview of `node`'s Server, whose Service `api` mounts the preview's own Volume `data`
/// and pulls its image on every create.
fn preview_on(node: &Node) -> (Namespace, ResolvedServiceSpec, DockerVolumeName) {
    let home = ployz_core::PreviewHome::of(&node.row.id);
    let namespace = Namespace::parse(format!("pv-0123456789abcdef-{home}-00c0ffee")).unwrap();
    let birth = ployz_core::PreviewNamespace::of(&namespace)
        .unwrap()
        .birth("data");
    let mut source = ployz_core::RawVolumeSource::Provisioned {
        name: DockerVolumeName::parse("data").unwrap(),
        maximum_bytes: ployz_core::ProvisionedVolumeMaximumBytes::new(
            std::num::NonZeroU64::new(1_073_741_824).unwrap(),
        ),
        labels: BTreeMap::new(),
        birth: Some(birth),
    }
    .admit()
    .unwrap();
    source.scope_to_namespace(&namespace);
    let mut preview = spec_with_sources(vec![source]);
    preview.name = spec("api").name;
    preview.pre_deploy = None;
    preview.update.monitor_millis = Some(0);
    preview.container.pull_policy = ployz_core::PullPolicy::Always;
    preview.container.image = "example.test/api:1".to_owned();
    let volume = namespace.volume_name(&DockerVolumeName::parse("data").unwrap());
    (namespace, preview, volume)
}

async fn close(
    service: &MachineService,
    namespace: &Namespace,
) -> Result<ployz_core::PreviewClosed, String> {
    let request = ployz_core::ClosePreviewRequest {
        deploy_lease: None,
        namespace: namespace.clone(),
    };
    let response = service
        .close_preview(Request::new(
            op::ClosePreview::into_request(request).encode().unwrap(),
        ))
        .await
        .map_err(|status| status.message().to_owned())?
        .into_inner()
        .decode_response()
        .unwrap();
    response
        .clone()
        .decode::<op::ClosePreview>()
        .map_err(|error| format!("{error}: {response:?}"))
}

fn calls_to(plugin: &FakePlugin, route: &str) -> usize {
    plugin
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(called, _)| called == route)
        .count()
}

/// A Close of a Namespace this Server never ran as a preview changes nothing: not an
/// ordinary Namespace, not another Server's preview, not its own preview it never opened.
#[tokio::test]
async fn a_close_of_a_preview_this_server_never_opened_touches_nothing() {
    let fleet = Fleet::start().await;
    let (unopened, _, _) = preview_on(fleet.node(0));
    let (elsewhere, _, _) = preview_on(fleet.node(1));
    let plugin = FakePlugin::default();
    plugin.reply(PREVIEW_CLOSE_ROUTE, json!({"Ok": {}}));
    let service = fleet.with_plugin(0, &plugin);
    for namespace in [unopened, elsewhere, Namespace::parse("app").unwrap()] {
        let refused = close(&service, &namespace).await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.contains("never ran")),
            "{namespace}: {refused:?}"
        );
    }
    assert_eq!(calls_to(&plugin, PREVIEW_CLOSE_ROUTE), 0);
}
