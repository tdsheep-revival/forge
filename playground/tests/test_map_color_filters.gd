extends SceneTree
var failures := 0
func check_color(actual: Color, expected: Color, message: String) -> void:
    if actual.a > 0:
        actual.r /= actual.a
        actual.g /= actual.a
        actual.b /= actual.a
    if maxf(maxf(absf(actual.r-expected.r),absf(actual.g-expected.g)),maxf(absf(actual.b-expected.b),absf(actual.a-expected.a))) > 0.025:
        failures += 1
        push_error(message + ': ' + str(actual) + ' expected ' + str(expected))
func leaf(color: Color, position: Vector2) -> Sprite2D:
    var image := Image.create(32,32,false,Image.FORMAT_RGBA8)
    image.fill(color)
    var sprite := Sprite2D.new()
    sprite.texture = ImageTexture.create_from_image(image)
    sprite.centered = false
    sprite.position = position
    sprite.set_meta('authored_color',[1,1,1,1,0,0,0,0])
    return sprite
func group(matrix: Array) -> CanvasGroup:
    var node := CanvasGroup.new()
    node.clear_margin = 0
    node.fit_margin = 0
    node.set_meta('color_filter',matrix)
    return node
func _initialize() -> void:
    call_deferred('_run')
func _run() -> void:
    var viewport := SubViewport.new()
    viewport.size = Vector2i(128,128)
    viewport.transparent_bg = true
    viewport.render_target_update_mode = SubViewport.UPDATE_ALWAYS
    viewport.world_2d = World2D.new()
    var map := MapScene2D.new()
    map.source_playback_enabled = false
    var composite := Node2D.new()
    composite.name = 'ColorComposite'
    map.add_child(composite)
    var bg := CanvasGroup.new()
    bg.name = 'bg'
    composite.add_child(bg)
    var effect := group([0,0,1,0,0, 1,0,0,0,0, 0,1,0,0,0, 0,0,0,.5,0])

    effect.set_meta('filter_color',[.5,1,1,1,0,.1,0,0])
    var pulse_leaf := leaf(Color(1,0,0,.5),Vector2(8,8))
    effect.add_child(pulse_leaf)
    effect.add_child(leaf(Color(0,0,1,.5),Vector2(24,8)))
    var outer_effect := group([1,0,0,0,0, 0,1,0,0,0, 0,0,1,0,0, 0,0,0,1,0])
    outer_effect.set_meta('filter_entity','filtered')
    outer_effect.add_child(effect)
    bg.add_child(outer_effect)
    var outer := group([1,0,0,0,-100, 0,1,0,0,0, 0,0,1,0,0, 0,0,0,1,0])
    var inner := group([1,0,0,0,300, 0,1,0,0,0, 0,0,1,0,0, 0,0,0,1,0])
    var inner_leaf := leaf(Color(.2,0,0,.8),Vector2(80,8))
    inner.add_child(inner_leaf)
    outer.add_child(inner)
    bg.add_child(outer)
    var direct := group([0,0,1,0,0, 1,0,0,0,0, 0,1,0,0,0, 0,0,0,1,0])
    direct.set_meta('filter_color',[.5,1,1,1,0,.05,0,0])
    var direct_leaf := leaf(Color(.4,.2,.6,.5),Vector2(8,48))
    direct_leaf.set_meta('authored_color',[.5,.5,1,1,0,0,0,0])
    direct.add_child(direct_leaf)
    bg.add_child(direct)
    var twin := group([0,0,1,0,0, 1,0,0,0,0, 0,1,0,0,0, 0,0,0,1,0])
    twin.set_meta('filter_color',[.5,1,1,1,0,.05,0,0])
    var twin_leaf := leaf(Color(.4,.2,.6,.5),Vector2(48,48))
    twin_leaf.set_meta('authored_color',[.5,.5,1,1,0,0,0,0])
    twin.add_child(twin_leaf)
    bg.add_child(twin)
    var separate := group([0,0,1,0,0, 1,0,0,0,0, 0,1,0,0,0, 0,0,0,1,0])
    separate.set_meta('filter_color',[.5,1,1,1,0,.05,0,0])
    var separate_leaf := leaf(Color(.4,.2,.6,.5),Vector2(8,80))
    separate_leaf.set_meta('authored_color',[.5,.5,1,1,0,0,0,0])
    separate_leaf.set_meta('entity','separate')
    separate.add_child(separate_leaf)
    bg.add_child(separate)
    var animated := group([1,0,0,0,0, 0,1,0,0,0, 0,0,1,0,0, 0,0,0,1,0])
    animated.name = 'AnimationFilter'
    var timeline := Node2D.new()
    timeline.set_meta('source_path','filtered-animation')
    timeline.set_meta('timeline',{'sequence':[0,0,1],'fps':24,'instance_key':'fixture'})
    for i in range(2):
        var variant := Node2D.new()
        variant.set_meta('frame_variant',i)
        variant.visible = i==0
        variant.add_child(leaf(Color.RED if i==0 else Color.GREEN,Vector2(80,80)))
        timeline.add_child(variant)
    animated.add_child(timeline)
    bg.add_child(animated)
    viewport.add_child(map)
    root.add_child(viewport)
    await process_frame
    await RenderingServer.frame_post_draw
    await process_frame
    await RenderingServer.frame_post_draw
    var image := viewport.get_texture().get_image()
    check_color(image.get_pixel(30,20),Color(1.0/3.0,1.0/3.0+.1,0,.375),'Filter must run after overlapping children composite')
    check_color(image.get_pixel(90,20),Color(1-100.0/255.0,0,0,.8),'Filter chain must clamp between matrices')
    check_color(image.get_pixel(1,1),Color(0,0,0,0),'Empty coverage remains transparent')
    check_color(image.get_pixel(16,60),Color(.3,.25,.1,.5),'Leaf color transform precedes filter; placement color follows it')
    if direct_leaf.get_meta('filter_premultiplied',true):
        failures += 1
        push_error('A static single SVG leaf must avoid an offscreen target')
    if direct_leaf.material != twin_leaf.material or direct_leaf.material == separate_leaf.material:
        failures += 1
        push_error('Identical filters share materials only within the entity tint domain')
    var redraws: int = map.filter_statistics().filter_redraw_requests
    for i in range(3):
        await process_frame
        await RenderingServer.frame_post_draw
    if map.filter_statistics().filter_redraw_requests != redraws:
        failures += 1
        push_error('Static filter targets must remain cached')
    map.set_source_frame('filtered-animation',1)
    await process_frame
    await RenderingServer.frame_post_draw
    if map.filter_statistics().filter_redraw_requests != redraws:
        failures += 1
        push_error('Repeated source states must not request a redraw')
    map.set_source_frame('filtered-animation',2)
    await process_frame
    await RenderingServer.frame_post_draw
    image = viewport.get_texture().get_image()
    check_color(image.get_pixel(90,90),Color.GREEN,'Source variant change refreshes the filtered target')
    if map.filter_statistics().filter_redraw_requests != redraws+1:
        failures += 1
        push_error('A variant change must redraw its target once')
    var animated_root: Node2D = bg.get_node('AnimationFilter')
    animated_root.hide()
    map.set_source_frame('filtered-animation',0)
    await process_frame
    await RenderingServer.frame_post_draw
    if map.filter_statistics().filter_redraw_requests != redraws+1 or map.filter_statistics().filter_targets_pending != 1:
        failures += 1
        push_error('Hidden clips keep pending changes without redrawing')
    animated_root.show()
    await process_frame
    await RenderingServer.frame_post_draw
    image = viewport.get_texture().get_image()
    check_color(image.get_pixel(90,90),Color.RED,'Showing a dirty clip renders its pending state')
    map.set_entity_color_transform('filtered',Color(1,1,1,.5),Color(.1,0,0,0))
    await process_frame
    await RenderingServer.frame_post_draw
    image = viewport.get_texture().get_image()
    check_color(image.get_pixel(30,20),Color(1.0/3.0+.1,1.0/3.0+.1,0,.1875),'Runtime entity tint follows clip filter exactly once')
    check_color(image.get_pixel(90,20),Color(1-100.0/255.0,0,0,.8),'Another clip remains independently colored')
    var edited := Image.create(32,32,false,Image.FORMAT_RGBA8)
    edited.fill(Color(.2,.3,.4,.8))
    inner_leaf.texture = ImageTexture.create_from_image(edited)
    map.invalidate_filter_contents(inner_leaf)
    await process_frame
    await RenderingServer.frame_post_draw
    image = viewport.get_texture().get_image()
    check_color(image.get_pixel(90,20),Color(1-100.0/255.0,.3,.4,.8),'Runtime input edits invalidate ancestor targets')
    var cached_color := image.get_pixel(30,20)
    pulse_leaf.material = pulse_leaf.material.duplicate()
    pulse_leaf.material.set_shader_parameter('ambient_kind',1.0)
    pulse_leaf.set_meta('ambient','pulse')
    var requests: int = map.filter_statistics().filter_redraw_requests
    map.set_ambient_enabled(true)
    await process_frame
    await RenderingServer.frame_post_draw
    image = viewport.get_texture().get_image()
    if map.filter_statistics().filter_redraw_requests != requests+2 or image.get_pixel(30,20)==cached_color:
        failures += 1
        push_error('Ambient changes redraw both nested filter targets')
    map.set_ambient_enabled(false)
    requests = map.filter_statistics().filter_redraw_requests
    await process_frame
    await RenderingServer.frame_post_draw
    if map.filter_statistics().filter_redraw_requests != requests:
        failures += 1
        push_error('Disabling ambient animation restores cached target reuse')
    print('MAP_COLOR_FILTERS: %s (%d failures)' % ['PASS' if failures==0 else 'FAIL',failures])
    quit(1 if failures else 0)
