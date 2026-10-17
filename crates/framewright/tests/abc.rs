//! Recognition of the authored ActionScript the pipeline reads as metadata.
//!
//! Every fixture here synthesizes its own ABC program byte by byte, because the
//! recognizers must be exercised against exactly the structure they claim to
//! accept — and against near-matching structures they must reject — without a
//! corpus asset ever appearing in the repository.

use framewright::core::geometry::Rect;
use framewright::core::ids::{CharacterId, FrameIndex};
use framewright::fixtures::{Movie, TagList};
use framewright::script::{root_bounds, terminal_walk_control};
use framewright::source::{Document, Error};

/// A minimal ABC writer: pools, methods, instances, classes and method bodies.
///
/// Indexes are returned one-based, matching the wire encoding (index zero is the
/// reserved "any" entry).
#[derive(Default)]
struct Abc {
    ints: Vec<i32>,
    uints: Vec<u32>,
    doubles: Vec<f64>,
    strings: Vec<String>,
    namespaces: Vec<(u8, u32)>,
    namespace_sets: Vec<Vec<u32>>,
    multinames: Vec<Vec<u8>>,
    methods: Vec<Vec<u8>>,
    instances: Vec<Vec<u8>>,
    classes: Vec<Vec<u8>>,
    scripts: Vec<Vec<u8>>,
    bodies: Vec<Vec<u8>>,
}

impl Abc {
    fn string(&mut self, value: &str) -> u32 {
        self.strings.push(value.to_string());
        self.strings.len() as u32
    }

    fn namespace(&mut self, kind: u8, name: u32) -> u32 {
        self.namespaces.push((kind, name));
        self.namespaces.len() as u32
    }

    fn qname(&mut self, namespace: u32, name: u32) -> u32 {
        let mut entry = vec![0x07];
        u30(&mut entry, namespace);
        u30(&mut entry, name);
        self.multinames.push(entry);
        self.multinames.len() as u32
    }

    fn method(&mut self) -> u32 {
        let mut entry = Vec::new();
        u30(&mut entry, 0); // parameter count
        u30(&mut entry, 0); // return type
        u30(&mut entry, 0); // method name
        entry.push(0); // flags
        self.methods.push(entry);
        // The method table is zero-based, unlike the constant pools.
        self.methods.len() as u32 - 1
    }

    fn trait_method(&mut self, name: u32, method: u32) -> Vec<u8> {
        let mut entry = Vec::new();
        u30(&mut entry, name);
        entry.push(1); // trait kind: method
        u30(&mut entry, 0); // dispatch id
        u30(&mut entry, method);
        entry
    }

    fn instance(&mut self, name: u32, super_name: u32, init_method: u32, traits: Vec<Vec<u8>>) {
        let mut entry = Vec::new();
        u30(&mut entry, name);
        u30(&mut entry, super_name);
        entry.push(0); // flags
        u30(&mut entry, 0); // interfaces
        u30(&mut entry, init_method);
        u30(&mut entry, traits.len() as u32);
        for trait_ in traits {
            entry.extend_from_slice(&trait_);
        }
        self.instances.push(entry);
    }

    fn class(&mut self, init_method: u32) {
        let mut entry = Vec::new();
        u30(&mut entry, init_method);
        u30(&mut entry, 0); // traits
        self.classes.push(entry);
    }

    fn body(&mut self, method: u32, code: &[u8], local_count: u32) {
        let mut entry = Vec::new();
        u30(&mut entry, method);
        u30(&mut entry, 4); // max stack
        u30(&mut entry, local_count);
        u30(&mut entry, 0); // init scope depth
        u30(&mut entry, 0); // max scope depth
        u30(&mut entry, code.len() as u32);
        entry.extend_from_slice(code);
        u30(&mut entry, 0); // exceptions
        u30(&mut entry, 0); // traits
        self.bodies.push(entry);
    }

    fn finish(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&16u16.to_le_bytes()); // minor version
        out.extend_from_slice(&46u16.to_le_bytes()); // major version

        let mut pool = Vec::new();
        u30(&mut pool, self.ints.len() as u32 + 1);
        for value in &self.ints {
            u30(&mut pool, *value as u32);
        }
        u30(&mut pool, self.uints.len() as u32 + 1);
        for value in &self.uints {
            u30(&mut pool, *value);
        }
        u30(&mut pool, self.doubles.len() as u32 + 1);
        for value in &self.doubles {
            pool.extend_from_slice(&value.to_le_bytes());
        }
        u30(&mut pool, self.strings.len() as u32 + 1);
        for value in &self.strings {
            u30(&mut pool, value.len() as u32);
            pool.extend_from_slice(value.as_bytes());
        }
        u30(&mut pool, self.namespaces.len() as u32 + 1);
        for (kind, name) in &self.namespaces {
            pool.push(*kind);
            u30(&mut pool, *name);
        }
        u30(&mut pool, self.namespace_sets.len() as u32 + 1);
        for set in &self.namespace_sets {
            u30(&mut pool, set.len() as u32);
            for index in set {
                u30(&mut pool, *index);
            }
        }
        u30(&mut pool, self.multinames.len() as u32 + 1);
        for entry in &self.multinames {
            pool.extend_from_slice(entry);
        }
        out.extend_from_slice(&pool);

        write_vec(&mut out, &self.methods);
        u30(&mut out, 0); // metadata
        write_vec(&mut out, &self.instances);
        // The class_info array has no length prefix; its length is the
        // instance count.
        for entry in &self.classes {
            out.extend_from_slice(entry);
        }
        write_vec(&mut out, &self.scripts);
        write_vec(&mut out, &self.bodies);
        out
    }
}

/// Writes a count-prefixed vector of pre-encoded entries.
fn write_vec(out: &mut Vec<u8>, entries: &[Vec<u8>]) {
    u30(out, entries.len() as u32);
    for entry in entries {
        out.extend_from_slice(entry);
    }
}

/// Writes an unsigned 30-bit value.
fn u30(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

/// Appends `getlocal_0; pushscope` — the method prologue.
fn prologue(code: &mut Vec<u8>) {
    code.push(0xd0);
    code.push(0x30);
}

/// Appends a `findpropstrict` on a multiname.
fn find_prop_strict(code: &mut Vec<u8>, multiname: u32) {
    code.push(0x5d);
    u30(code, multiname);
}

/// Appends a `setproperty` on a multiname.
fn set_property(code: &mut Vec<u8>, multiname: u32) {
    code.push(0x61);
    u30(code, multiname);
}

/// Appends a `callpropvoid` on a multiname.
fn call_prop_void(code: &mut Vec<u8>, multiname: u32, args: u32) {
    code.push(0x4f);
    u30(code, multiname);
    u30(code, args);
}

/// Builds an ABC with a class whose `frame1` records the four bound literals.
///
/// `super_name` is the class's superclass local name, `values` the four bound
/// literals in `startX, startY, endX, endY` order.
fn map_bounds_abc(super_name: &str, values: [i16; 4]) -> Vec<u8> {
    let mut abc = Abc::default();
    let class = abc.string("MyMap");
    let super_name = abc.string(super_name);
    let frame1 = abc.string("frame1");
    let start_x = abc.string("startX");
    let start_y = abc.string("startY");
    let end_x = abc.string("endX");
    let end_y = abc.string("endY");
    let namespace = abc.namespace(0x16, 0);

    let mn_class = abc.qname(namespace, class);
    let mn_super = abc.qname(namespace, super_name);
    let mn_frame1 = abc.qname(namespace, frame1);
    let names = [
        abc.qname(namespace, start_x),
        abc.qname(namespace, start_y),
        abc.qname(namespace, end_x),
        abc.qname(namespace, end_y),
    ];

    let method = abc.method();
    let trait_ = abc.trait_method(mn_frame1, method);
    abc.instance(mn_class, mn_super, method, vec![trait_]);
    abc.class(method);

    let mut code = Vec::new();
    prologue(&mut code);
    for (multiname, value) in names.iter().zip(values) {
        find_prop_strict(&mut code, *multiname);
        code.push(0x25); // pushshort
        u30(&mut code, value as u32);
        set_property(&mut code, *multiname);
    }
    code.push(0x47); // returnvoid
    abc.body(method, &code, 1);
    abc.finish()
}

/// Builds a document carrying one export and one root-frame ABC payload.
fn document(abc: &[u8], name: &str) -> Document {
    let mut tags = TagList::new();
    tags.export(7, name);
    tags.do_abc(abc);
    let bytes = Movie::new().frame_count(1).tags(&tags).build_fws();
    Document::load(&bytes).expect("synthetic document loads")
}

#[test]
fn record_bounds_are_recognized() {
    let abc = map_bounds_abc("MapMc", [0, 0, 10, 20]);
    let document = document(&abc, "MyMap");
    let bounds = root_bounds(&document, CharacterId::new(7)).expect("bounds recognize");
    assert_eq!(bounds, Some(Rect::new(0.0, 0.0, 10.0, 20.0)));
}

#[test]
fn a_foreign_superclass_is_not_recognized() {
    let abc = map_bounds_abc("OtherBase", [0, 0, 10, 20]);
    let document = document(&abc, "MyMap");
    let bounds = root_bounds(&document, CharacterId::new(7)).expect("bounds parsed");
    assert_eq!(bounds, None);
}

#[test]
fn a_missing_export_name_is_not_recognized() {
    let abc = map_bounds_abc("MapMc", [0, 0, 10, 20]);
    let document = document(&abc, "AnotherName");
    let bounds = root_bounds(&document, CharacterId::new(7)).expect("bounds parsed");
    assert_eq!(bounds, None);
}

#[test]
fn a_computed_bound_is_rejected() {
    let mut abc = Abc::default();
    let class = abc.string("MyMap");
    let super_name = abc.string("MapMc");
    let frame1 = abc.string("frame1");
    let start_x = abc.string("startX");
    let namespace = abc.namespace(0x16, 0);
    let mn_class = abc.qname(namespace, class);
    let mn_super = abc.qname(namespace, super_name);
    let mn_frame1 = abc.qname(namespace, frame1);
    let mn_start = abc.qname(namespace, start_x);
    let method = abc.method();
    let trait_ = abc.trait_method(mn_frame1, method);
    abc.instance(mn_class, mn_super, method, vec![trait_]);
    abc.class(method);

    // `this.startX = this.something();` — a computed value, not a literal.
    let mut code = Vec::new();
    prologue(&mut code);
    find_prop_strict(&mut code, mn_start);
    code.push(0xd0); // getlocal_0
    code.push(0x66); // getproperty
    u30(&mut code, mn_start);
    code.push(0xa0); // add
    set_property(&mut code, mn_start);
    code.push(0x47); // returnvoid
    abc.body(method, &code, 1);

    let document = document(&abc.finish(), "MyMap");
    let error = root_bounds(&document, CharacterId::new(7)).expect_err("computed bound rejected");
    assert!(matches!(error, Error::Malformed { .. }), "{error}");
}

#[test]
fn malformed_abc_is_a_hard_error() {
    let document = document(b"this is not a valid ABC payload", "MyMap");
    let error = root_bounds(&document, CharacterId::new(7)).expect_err("malformed payload");
    assert!(matches!(error, Error::Malformed { .. }), "{error}");
}

/// The generated loop control a frame script body carries.
enum Control {
    /// `gotoAndPlay(0)` back to the walk loop's first frame.
    GotoAndPlay,
    /// A bare `stop()`.
    Stop,
}

/// Builds an ABC that registers a frame script at `index` referencing a method
/// named `method_name` whose body is the given loop control.
fn walk_control_abc(index: u32, method_name: &str, control: Control) -> Vec<u8> {
    let mut abc = Abc::default();
    let class = abc.string("Clip");
    let base = abc.string("MovieClip");
    let add_frame_script = abc.string("addFrameScript");
    let method_name = abc.string(method_name);
    let control_name = abc.string(match control {
        Control::GotoAndPlay => "gotoAndPlay",
        Control::Stop => "stop",
    });
    let namespace = abc.namespace(0x16, 0);
    let mn_class = abc.qname(namespace, class);
    let mn_base = abc.qname(namespace, base);
    let mn_add = abc.qname(namespace, add_frame_script);
    let mn_method = abc.qname(namespace, method_name);
    let mn_control = abc.qname(namespace, control_name);

    let registration = abc.method();
    let control_method = abc.method();
    let trait_ = abc.trait_method(mn_method, control_method);
    abc.instance(mn_class, mn_base, registration, vec![trait_]);
    abc.class(registration);

    let mut code = Vec::new();
    prologue(&mut code);
    find_prop_strict(&mut code, mn_add);
    code.push(0x24); // pushbyte
    code.push(index as u8);
    code.push(0xd0); // getlocal_0
    code.push(0x66); // getproperty
    u30(&mut code, mn_method);
    call_prop_void(&mut code, mn_add, 2);
    code.push(0x47); // returnvoid
    abc.body(registration, &code, 1);

    let mut control_code = Vec::new();
    prologue(&mut control_code);
    find_prop_strict(&mut control_code, mn_control);
    match control {
        Control::GotoAndPlay => {
            control_code.push(0x24); // pushbyte 0
            control_code.push(0);
            call_prop_void(&mut control_code, mn_control, 1);
        }
        Control::Stop => call_prop_void(&mut control_code, mn_control, 0),
    }
    control_code.push(0x47); // returnvoid
    abc.body(control_method, &control_code, 1);
    abc.finish()
}

#[test]
fn terminal_control_at_the_terminal_frame_is_recognized() {
    let abc = walk_control_abc(2, "frame3", Control::GotoAndPlay);
    let document = document(&abc, "Clip");
    let found = terminal_walk_control(
        &document,
        CharacterId::ROOT,
        FrameIndex::new(3),
        FrameIndex::new(0),
        "move",
    )
    .expect("control recognize");
    assert!(
        found,
        "a gotoAndPlay back to the loop is the generated control"
    );
}

#[test]
fn a_jump_to_another_pose_is_not_recognized() {
    let abc = walk_control_abc(2, "frame3", Control::GotoAndPlay);
    let document = document(&abc, "Clip");
    let found = terminal_walk_control(
        &document,
        CharacterId::ROOT,
        FrameIndex::new(3),
        FrameIndex::new(9),
        "move",
    )
    .expect("control parsed");
    assert!(!found, "the registered jump lands on another pose");
}

#[test]
fn terminal_stop_control_is_recognized() {
    let abc = walk_control_abc(0, "frame1", Control::Stop);
    let document = document(&abc, "Clip");
    let found = terminal_walk_control(
        &document,
        CharacterId::ROOT,
        FrameIndex::new(1),
        FrameIndex::new(0),
        "move",
    )
    .expect("control recognize");
    assert!(found, "a bare stop is the generated control too");
}

#[test]
fn a_registration_for_another_frame_is_not_recognized() {
    let abc = walk_control_abc(5, "frame6", Control::GotoAndPlay);
    let document = document(&abc, "Clip");
    let found = terminal_walk_control(
        &document,
        CharacterId::ROOT,
        FrameIndex::new(3),
        FrameIndex::new(0),
        "move",
    )
    .expect("control parsed");
    assert!(!found);
}

#[test]
fn an_unreferenced_frame_method_is_not_recognized() {
    // A `frame<n>`-named method whose body is the control, but which no
    // `addFrameScript` call registers.
    let mut abc = Abc::default();
    let class = abc.string("Clip");
    let base = abc.string("MovieClip");
    let frame5 = abc.string("frame5");
    let stop = abc.string("stop");
    let namespace = abc.namespace(0x16, 0);
    let mn_class = abc.qname(namespace, class);
    let mn_base = abc.qname(namespace, base);
    let mn_frame5 = abc.qname(namespace, frame5);
    let mn_stop = abc.qname(namespace, stop);

    let init = abc.method();
    let control_method = abc.method();
    let trait_ = abc.trait_method(mn_frame5, control_method);
    abc.instance(mn_class, mn_base, init, vec![trait_]);
    abc.class(init);

    let mut init_code = Vec::new();
    prologue(&mut init_code);
    init_code.push(0x47); // returnvoid
    abc.body(init, &init_code, 1);

    let mut control = Vec::new();
    prologue(&mut control);
    find_prop_strict(&mut control, mn_stop);
    call_prop_void(&mut control, mn_stop, 0);
    control.push(0x47);
    abc.body(control_method, &control, 1);

    let document = document(&abc.finish(), "Clip");
    let found = terminal_walk_control(
        &document,
        CharacterId::ROOT,
        FrameIndex::new(1),
        FrameIndex::new(0),
        "move",
    )
    .expect("control parsed");
    assert!(!found);
}
