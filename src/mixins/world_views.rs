fn visor_world_views(views: &mut WorldViews<'_>) {
    for request in ::mod_visor::wanted_views() {
        let view = WorldView::new(
            request.id,
            DVec3::new(request.camera[0], request.camera[1], request.camera[2]),
            request.yaw,
            request.pitch,
            request.fov_degrees,
            request.size,
        )
        .with_roll(request.roll);
        if let Err(refusal) = views.push(view) {
            ::mod_visor::view_refused(request.id, &::std::format!("{:?}", refusal.reason));
        }
    }
}
