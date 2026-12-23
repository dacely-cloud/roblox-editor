//! SerializationService:SerializeValue / DeserializeValue: a value as a
//! buffer and back. The types, the limits and what happens to mixed tables,
//! gaps and keys are Roblox's (docs); the bytes are this engine's own, since
//! Roblox does not publish its layout, and so are the error texts. The tags
//! never change their meaning: games keep these buffers in data stores.

use glam::{Mat3, Vec2, Vec3};
use mlua::{Lua, Value};
use rbx_dom_weak::types::{BrickColor, Font, FontStyle, FontWeight};
use roblox_editor_core::math::Xform;

use crate::ltypes::*;
use crate::runtime::domains::gui_input::path2d::LPath2DControlPoint;
use crate::runtime::remote_xfer::{export, import, key_to_bytes, Xfer};
use crate::runtime::rt_err;

const HEADER: [u8; 2] = [0xb5, 1];
const MAX_DEPTH: usize = 100;
const MAX_ENTRIES: usize = 250_000;
const MAX_VARIABLE: usize = 4 << 20;

mod tag {
    pub const NIL: u8 = 0;
    pub const FALSE: u8 = 1;
    pub const TRUE: u8 = 2;
    pub const NUMBER: u8 = 3;
    pub const STRING: u8 = 4;
    pub const BUFFER: u8 = 5;
    pub const ARRAY: u8 = 6;
    pub const DICT: u8 = 7;
    pub const VECTOR2: u8 = 8;
    pub const VECTOR2_INT16: u8 = 9;
    pub const VECTOR3: u8 = 10;
    pub const VECTOR3_INT16: u8 = 11;
    pub const CFRAME: u8 = 12;
    pub const RAY: u8 = 13;
    pub const RECT: u8 = 14;
    pub const REGION3: u8 = 15;
    pub const REGION3_INT16: u8 = 16;
    pub const NUMBER_RANGE: u8 = 17;
    pub const COLOR3: u8 = 18;
    pub const BRICK_COLOR: u8 = 19;
    pub const COLOR_SEQUENCE: u8 = 20;
    pub const COLOR_KEYPOINT: u8 = 21;
    pub const NUMBER_SEQUENCE: u8 = 22;
    pub const NUMBER_KEYPOINT: u8 = 23;
    pub const UDIM: u8 = 24;
    pub const UDIM2: u8 = 25;
    pub const PATH2D_POINT: u8 = 26;
    pub const FONT: u8 = 27;
    pub const ENUM_ITEM: u8 = 28;
    pub const AXES: u8 = 29;
    pub const FACES: u8 = 30;
    pub const PHYSICAL_PROPERTIES: u8 = 31;
    pub const CAPABILITIES: u8 = 32;
    pub const TWEEN_INFO: u8 = 33;
}

/// `value` as the bytes of a buffer.
pub fn encode(lua: &Lua, value: &Value) -> mlua::Result<Vec<u8>> {
    let mut w = Writer { out: HEADER.to_vec(), entries: 0, variable: 0, open: Vec::new() };
    if value.is_nil() {
        return Err(rt_err("Cannot serialize nil"));
    }
    w.value(lua, value)?;
    Ok(w.out)
}

/// The value `encode` made `bytes` of.
pub fn decode(lua: &Lua, bytes: &[u8]) -> mlua::Result<Value> {
    let Some(rest) = bytes.strip_prefix(&HEADER) else { return Err(corrupt()) };
    let mut r = Reader { rest, entries: 0 };
    let tag = r.u8()?;
    if tag == tag::NIL {
        return Err(corrupt());
    }
    let value = r.value(lua, tag, 0)?;
    if r.rest.is_empty() { Ok(value) } else { Err(corrupt()) }
}

fn corrupt() -> mlua::Error {
    rt_err("The buffer does not hold a serialized value")
}

struct Writer {
    out: Vec<u8>,
    entries: usize,
    variable: usize,
    /// The tables being written, outermost first.
    open: Vec<usize>,
}

impl Writer {
    fn floats(&mut self, list: &[f32]) {
        self.out.extend(list.iter().flat_map(|v| v.to_le_bytes()));
    }

    fn shorts(&mut self, list: &[i16]) {
        self.out.extend(list.iter().flat_map(|v| v.to_le_bytes()));
    }

    fn count(&mut self, n: usize) {
        let mut n = n;
        while n >= 0x80 {
            self.out.push(n as u8 | 0x80);
            n >>= 7;
        }
        self.out.push(n as u8);
    }

    fn bytes(&mut self, b: &[u8]) -> mlua::Result<()> {
        self.variable += b.len();
        if self.variable > MAX_VARIABLE {
            return Err(rt_err("Cannot serialize more than 4 MiB of strings and buffers"));
        }
        self.count(b.len());
        self.out.extend_from_slice(b);
        Ok(())
    }

    fn udim(&mut self, u: LUDim) {
        self.floats(&[u.scale]);
        self.out.extend(u.offset.to_le_bytes());
    }

    fn enum_item(&mut self, e: &LEnumItem) -> mlua::Result<()> {
        self.bytes(e.enum_type.as_bytes())?;
        self.out.extend(e.value.to_le_bytes());
        Ok(())
    }

    fn entry(&mut self) -> mlua::Result<()> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err(rt_err("Cannot serialize more than 250000 table entries"));
        }
        Ok(())
    }

    fn table(&mut self, lua: &Lua, t: &mlua::Table) -> mlua::Result<()> {
        let id = t.to_pointer() as usize;
        if self.open.contains(&id) {
            return Err(rt_err("Cannot serialize a table that contains itself"));
        }
        if self.open.len() == MAX_DEPTH {
            return Err(rt_err("Cannot serialize tables nested more than 100 levels deep"));
        }
        self.open.push(id);
        let len = t.raw_len();
        if len > 0 {
            self.out.push(tag::ARRAY);
            self.count(len);
            for i in 1..=len {
                self.entry()?;
                self.value(lua, &t.raw_get::<Value>(i)?)?;
            }
        } else {
            self.out.push(tag::DICT);
            // (each entry behind a 1, a 0 at the end: the count isn't known)
            for pair in t.clone().pairs::<Value, Value>() {
                let (k, v) = pair?;
                self.entry()?;
                self.out.push(1);
                match &k {
                    Value::Boolean(b) => self.bytes(if *b { b"true" } else { b"false" })?,
                    k => self.bytes(&key_to_bytes(lua, k)?)?,
                }
                self.value(lua, &v)?;
            }
            self.out.push(0);
        }
        self.open.pop();
        Ok(())
    }

    fn value(&mut self, lua: &Lua, v: &Value) -> mlua::Result<()> {
        if let Value::Table(t) = v {
            return self.table(lua, t);
        }
        if let Value::UserData(u) = v {
            if let Ok(p) = u.borrow::<LPath2DControlPoint>() {
                self.out.push(tag::PATH2D_POINT);
                for u in [p.pos, p.left, p.right] {
                    self.udim(u.x);
                    self.udim(u.y);
                }
                return Ok(());
            }
        }
        let refused = || rt_err(format!("Cannot serialize a value of type {}", crate::cmeta::type_name(v)));
        match export(v)? {
            Xfer::Nil if v.is_nil() => self.out.push(tag::NIL),
            Xfer::Bool(b) => self.out.push(if b { tag::TRUE } else { tag::FALSE }),
            Xfer::Num(n) => {
                self.out.push(tag::NUMBER);
                self.out.extend(n.to_le_bytes());
            }
            Xfer::Str(s) => {
                self.out.push(tag::STRING);
                self.bytes(&s)?;
            }
            Xfer::Buffer(b) => {
                self.out.push(tag::BUFFER);
                self.bytes(&b)?;
            }
            Xfer::V2(v) => {
                self.out.push(tag::VECTOR2);
                self.floats(&v.to_array());
            }
            Xfer::V2i(v) => {
                self.out.push(tag::VECTOR2_INT16);
                self.shorts(&v);
            }
            Xfer::V3(v) => {
                self.out.push(tag::VECTOR3);
                self.floats(&v.to_array());
            }
            Xfer::V3i(v) => {
                self.out.push(tag::VECTOR3_INT16);
                self.shorts(&v);
            }
            Xfer::CF(c) => {
                self.out.push(tag::CFRAME);
                self.floats(&c.pos.to_array());
                self.floats(&c.rot.to_cols_array());
            }
            Xfer::Ray(r) => {
                self.out.push(tag::RAY);
                self.floats(&r.origin.to_array());
                self.floats(&r.direction.to_array());
            }
            Xfer::Rect(r) => {
                self.out.push(tag::RECT);
                self.floats(&[r.min.x, r.min.y, r.max.x, r.max.y]);
            }
            Xfer::Region3(r) => {
                self.out.push(tag::REGION3);
                self.floats(&r.min.to_array());
                self.floats(&r.max.to_array());
            }
            Xfer::Region3i(r) => {
                self.out.push(tag::REGION3_INT16);
                self.shorts(&r.min.0);
                self.shorts(&r.max.0);
            }
            Xfer::NumberRange(r) => {
                self.out.push(tag::NUMBER_RANGE);
                self.floats(&[r.min, r.max]);
            }
            Xfer::C3(c) => {
                self.out.push(tag::COLOR3);
                self.floats(&c);
            }
            Xfer::Brick(b) => {
                self.out.push(tag::BRICK_COLOR);
                self.out.extend((b as u16).to_le_bytes());
            }
            Xfer::ColorSequence(ks) => {
                self.out.push(tag::COLOR_SEQUENCE);
                self.count(ks.len());
                for k in &ks {
                    self.floats(&[k.time, k.value[0], k.value[1], k.value[2]]);
                }
            }
            Xfer::ColorSequenceKeypoint(k) => {
                self.out.push(tag::COLOR_KEYPOINT);
                self.floats(&[k.time, k.value[0], k.value[1], k.value[2]]);
            }
            Xfer::NumberSequence(ks) => {
                self.out.push(tag::NUMBER_SEQUENCE);
                self.count(ks.len());
                for k in &ks {
                    self.floats(&[k.time, k.value, k.envelope]);
                }
            }
            Xfer::NumberSequenceKeypoint(k) => {
                self.out.push(tag::NUMBER_KEYPOINT);
                self.floats(&[k.time, k.value, k.envelope]);
            }
            Xfer::UDim(u) => {
                self.out.push(tag::UDIM);
                self.udim(u);
            }
            Xfer::UDim2(u) => {
                self.out.push(tag::UDIM2);
                self.udim(u.x);
                self.udim(u.y);
            }
            Xfer::Font(f) => {
                self.out.push(tag::FONT);
                self.bytes(f.family.as_bytes())?;
                self.out.extend(f.weight.as_u16().to_le_bytes());
                self.out.push(f.style.as_u8());
            }
            Xfer::EnumItem(e) => {
                self.out.push(tag::ENUM_ITEM);
                self.enum_item(&e)?;
            }
            Xfer::Axes(a) => self.out.extend([tag::AXES, a]),
            Xfer::Faces(f) => self.out.extend([tag::FACES, f]),
            Xfer::PhysicalProperties(p) => {
                self.out.extend([tag::PHYSICAL_PROPERTIES, p.default as u8]);
                self.floats(&[p.density, p.friction, p.elasticity, p.friction_weight, p.elasticity_weight, p.acoustic_absorption]);
            }
            Xfer::SecurityCapabilities(caps) => {
                self.out.push(tag::CAPABILITIES);
                self.count(caps.len());
                for c in &caps {
                    self.bytes(c.as_bytes())?;
                }
            }
            Xfer::TweenInfo(t) => {
                self.out.push(tag::TWEEN_INFO);
                self.out.extend(t.time.to_le_bytes());
                self.out.extend(t.delay_time.to_le_bytes());
                self.out.extend(t.repeat_count.to_le_bytes());
                self.out.push(t.reverses as u8);
                self.enum_item(&t.easing_style)?;
                self.enum_item(&t.easing_direction)?;
            }
            _ => return Err(refused()),
        }
        Ok(())
    }
}

struct Reader<'a> {
    rest: &'a [u8],
    entries: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> mlua::Result<&'a [u8]> {
        if n > self.rest.len() {
            return Err(corrupt());
        }
        let (a, b) = self.rest.split_at(n);
        self.rest = b;
        Ok(a)
    }

    fn array<const N: usize>(&mut self) -> mlua::Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| corrupt())
    }

    fn u8(&mut self) -> mlua::Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn bool(&mut self) -> mlua::Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(corrupt()),
        }
    }

    fn f32(&mut self) -> mlua::Result<f32> {
        Ok(f32::from_le_bytes(self.array()?))
    }

    fn f64(&mut self) -> mlua::Result<f64> {
        Ok(f64::from_le_bytes(self.array()?))
    }

    fn floats<const N: usize>(&mut self) -> mlua::Result<[f32; N]> {
        let mut out = [0.0; N];
        for v in &mut out {
            *v = self.f32()?;
        }
        Ok(out)
    }

    fn shorts<const N: usize>(&mut self) -> mlua::Result<[i16; N]> {
        let mut out = [0; N];
        for v in &mut out {
            *v = i16::from_le_bytes(self.array()?);
        }
        Ok(out)
    }

    /// A count of things at least `each` bytes long.
    fn count(&mut self, each: usize) -> mlua::Result<usize> {
        let mut n = 0usize;
        for shift in (0..35).step_by(7) {
            let b = self.u8()?;
            n |= ((b & 0x7f) as usize) << shift;
            if b < 0x80 {
                return if n <= self.rest.len() / each { Ok(n) } else { Err(corrupt()) };
            }
        }
        Err(corrupt())
    }

    fn bytes(&mut self) -> mlua::Result<&'a [u8]> {
        let n = self.count(1)?;
        self.take(n)
    }

    fn text(&mut self) -> mlua::Result<String> {
        String::from_utf8(self.bytes()?.to_vec()).map_err(|_| corrupt())
    }

    fn vec3(&mut self) -> mlua::Result<Vec3> {
        Ok(Vec3::from_array(self.floats()?))
    }

    fn udim(&mut self) -> mlua::Result<LUDim> {
        Ok(LUDim { scale: self.f32()?, offset: i32::from_le_bytes(self.array()?) })
    }

    fn udim2(&mut self) -> mlua::Result<LUDim2> {
        Ok(LUDim2 { x: self.udim()?, y: self.udim()? })
    }

    fn enum_item(&mut self) -> mlua::Result<LEnumItem> {
        let name = self.text()?;
        LEnumItem::from_value(&name, u32::from_le_bytes(self.array()?)).ok_or_else(corrupt)
    }

    fn color_keypoint(&mut self) -> mlua::Result<LColorSequenceKeypoint> {
        let [time, r, g, b] = self.floats()?;
        Ok(LColorSequenceKeypoint { time, value: [r, g, b] })
    }

    fn number_keypoint(&mut self) -> mlua::Result<LNumberSequenceKeypoint> {
        let [time, value, envelope] = self.floats()?;
        Ok(LNumberSequenceKeypoint { time, value, envelope })
    }

    fn entry(&mut self) -> mlua::Result<()> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES { Err(corrupt()) } else { Ok(()) }
    }

    fn value(&mut self, lua: &Lua, tag: u8, depth: usize) -> mlua::Result<Value> {
        let x = match tag {
            tag::ARRAY | tag::DICT if depth == MAX_DEPTH => return Err(corrupt()),
            tag::ARRAY => {
                let n = self.count(1)?;
                let t = lua.create_table_with_capacity(n.min(MAX_ENTRIES), 0)?;
                for i in 1..=n {
                    self.entry()?;
                    let tag = self.u8()?;
                    let v = self.value(lua, tag, depth + 1)?;
                    if !v.is_nil() {
                        t.raw_set(i, v)?;
                    }
                }
                return Ok(Value::Table(t));
            }
            tag::DICT => {
                let t = lua.create_table()?;
                while self.bool()? {
                    self.entry()?;
                    let k = lua.create_string(self.bytes()?)?;
                    let tag = self.u8()?;
                    t.raw_set(k, self.value(lua, tag, depth + 1)?)?;
                }
                return Ok(Value::Table(t));
            }
            tag::PATH2D_POINT => {
                let point = LPath2DControlPoint { pos: self.udim2()?, left: self.udim2()?, right: self.udim2()? };
                return Ok(Value::UserData(lua.create_userdata(point)?));
            }
            tag::NIL => Xfer::Nil,
            tag::FALSE => Xfer::Bool(false),
            tag::TRUE => Xfer::Bool(true),
            tag::NUMBER => Xfer::Num(self.f64()?),
            tag::STRING => Xfer::Str(self.bytes()?.into()),
            tag::BUFFER => Xfer::Buffer(self.bytes()?.into()),
            tag::VECTOR2 => Xfer::V2(Vec2::from_array(self.floats()?)),
            tag::VECTOR2_INT16 => Xfer::V2i(self.shorts()?),
            tag::VECTOR3 => Xfer::V3(self.vec3()?),
            tag::VECTOR3_INT16 => Xfer::V3i(self.shorts()?),
            tag::CFRAME => Xfer::CF(Box::new(Xform { pos: self.vec3()?, rot: Mat3::from_cols_array(&self.floats()?) })),
            tag::RAY => Xfer::Ray(Box::new(LRay { origin: self.vec3()?, direction: self.vec3()? })),
            tag::RECT => {
                let [a, b, c, d] = self.floats()?;
                Xfer::Rect(LRect { min: Vec2::new(a, b), max: Vec2::new(c, d) })
            }
            tag::REGION3 => Xfer::Region3(Box::new(LRegion3 { min: self.vec3()?, max: self.vec3()? })),
            tag::REGION3_INT16 => {
                Xfer::Region3i(LRegion3int16 { min: LVector3int16(self.shorts()?), max: LVector3int16(self.shorts()?) })
            }
            tag::NUMBER_RANGE => {
                let [min, max] = self.floats()?;
                Xfer::NumberRange(LNumberRange { min, max })
            }
            tag::COLOR3 => Xfer::C3(self.floats()?),
            tag::BRICK_COLOR => Xfer::Brick(BrickColor::from_number(u16::from_le_bytes(self.array()?)).ok_or_else(corrupt)?),
            tag::COLOR_SEQUENCE => {
                let n = self.count(16)?;
                Xfer::ColorSequence((0..n).map(|_| self.color_keypoint()).collect::<mlua::Result<_>>()?)
            }
            tag::COLOR_KEYPOINT => Xfer::ColorSequenceKeypoint(self.color_keypoint()?),
            tag::NUMBER_SEQUENCE => {
                let n = self.count(12)?;
                Xfer::NumberSequence((0..n).map(|_| self.number_keypoint()).collect::<mlua::Result<_>>()?)
            }
            tag::NUMBER_KEYPOINT => Xfer::NumberSequenceKeypoint(self.number_keypoint()?),
            tag::UDIM => Xfer::UDim(self.udim()?),
            tag::UDIM2 => Xfer::UDim2(self.udim2()?),
            tag::FONT => Xfer::Font(Box::new(Font {
                family: self.text()?,
                weight: FontWeight::from_u16(u16::from_le_bytes(self.array()?)).ok_or_else(corrupt)?,
                style: FontStyle::from_u8(self.u8()?).ok_or_else(corrupt)?,
                cached_face_id: None,
            })),
            tag::ENUM_ITEM => Xfer::EnumItem(Box::new(self.enum_item()?)),
            tag::AXES => Xfer::Axes(Some(self.u8()?).filter(|b| *b < 8).ok_or_else(corrupt)?),
            tag::FACES => Xfer::Faces(Some(self.u8()?).filter(|b| *b < 64).ok_or_else(corrupt)?),
            tag::PHYSICAL_PROPERTIES => {
                let default = self.bool()?;
                let [density, friction, elasticity, friction_weight, elasticity_weight, acoustic_absorption] = self.floats()?;
                Xfer::PhysicalProperties(Box::new(LPhysicalProperties(roblox_editor_core::mech::PhysicalProperties {
                    density,
                    friction,
                    elasticity,
                    friction_weight,
                    elasticity_weight,
                    acoustic_absorption,
                    default,
                })))
            }
            tag::CAPABILITIES => {
                let n = self.count(1)?;
                Xfer::SecurityCapabilities((0..n).map(|_| self.text()).collect::<mlua::Result<_>>()?)
            }
            tag::TWEEN_INFO => Xfer::TweenInfo(Box::new(LTweenInfo {
                time: self.f64()?,
                delay_time: self.f64()?,
                repeat_count: i32::from_le_bytes(self.array()?),
                reverses: self.bool()?,
                easing_style: self.enum_item()?,
                easing_direction: self.enum_item()?,
            })),
            _ => return Err(corrupt()),
        };
        import(lua, &x, &|_| None)
    }
}

#[cfg(test)]
mod tests {
    use crate::runtime::{RunMode, Runtime, World};
    use rbx_dom_weak::InstanceBuilder;
    use roblox_editor_core::doc::Document;

    fn run(src: &str) -> Vec<String> {
        let mut d = Document::new_place();
        let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let source = format!("local S = game:GetService('SerializationService')\n{src}");
        let s = d.dom.insert(sss, InstanceBuilder::new("Script").with_name("T").with_property("Source", source));
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(s);
        rt.leave().output.into_iter().map(|(_, t)| t.split("  \u{2014}  ").next().unwrap_or_default().to_string()).collect()
    }

    #[test]
    fn every_documented_type_comes_back() {
        let out = run(r#"
            local values = {
                true, false, 1.5, -0.1, 1 / 0, "text\0more", "",
                Vector2.new(1, 2.5), Vector2int16.new(-3, 4), Vector3.new(1, 2, 3), Vector3int16.new(1, -2, 3),
                CFrame.new(1, 2, 3) * CFrame.Angles(0.3, 0.2, 0.1), Ray.new(Vector3.one, Vector3.yAxis),
                Rect.new(1, 2, 3, 4), Region3.new(Vector3.zero, Vector3.one),
                Region3int16.new(Vector3int16.new(1, 2, 3), Vector3int16.new(4, 5, 6)), NumberRange.new(1, 2),
                Color3.new(0.1, 0.2, 3), BrickColor.new("Bright red"),
                ColorSequence.new(Color3.new(1, 0, 0), Color3.new(0, 0, 1)), ColorSequenceKeypoint.new(0.5, Color3.new(1, 1, 0)),
                NumberSequence.new(0, 1), NumberSequenceKeypoint.new(0.5, 1, 0.25), UDim.new(0.5, 3), UDim2.new(1, 2, 3, 4),
                Path2DControlPoint.new(UDim2.new(0, 1, 0, 2), UDim2.new(0, 3, 0, 4), UDim2.new(0, 5, 0, 6)),
                Font.new("rbxasset://fonts/families/Roboto.json", Enum.FontWeight.Bold, Enum.FontStyle.Italic),
                Enum.Material.Wood, Axes.new(Enum.Axis.X), Faces.new(Enum.NormalId.Top, Enum.NormalId.Left),
                PhysicalProperties.new(1, 0.2, 0.3, 4, 5), SecurityCapabilities.new(Enum.SecurityCapability.Basic),
                TweenInfo.new(2, Enum.EasingStyle.Back, Enum.EasingDirection.In, 3, true, 0.5),
            }
            local bad = 0
            for i, v in values do
                local back = S:DeserializeValue(S:SerializeValue(v))
                if typeof(back) ~= typeof(v) or (back ~= v and tostring(back) ~= tostring(v)) then
                    bad += 1 print("differs", typeof(v), tostring(v), tostring(back))
                end
            end
            local all = S:DeserializeValue(S:SerializeValue(values, Enum.SerializationFormat.Binary))
            local b = S:DeserializeValue(S:SerializeValue(buffer.fromstring("ab")))
            print(#values, #all, bad, all[1], all[2], buffer.tostring(b))
        "#);
        assert_eq!(out, ["33 33 0 true false ab"]);
    }

    #[test]
    fn tables_keep_what_the_docs_say() {
        let out = run(r#"
            local shared = { x = 1 }
            local t = S:DeserializeValue(S:SerializeValue({ list = { 1, 2, 3 }, a = shared, b = shared, e = {} }))
            print(#t.list, t.a.x, t.a ~= t.b, next(t.e))
            local mixed = S:DeserializeValue(S:SerializeValue(setmetatable({ 1, 2, key = 3 }, { __index = { z = 1 } })))
            print(#mixed, mixed.key, getmetatable(mixed), mixed.z)
            local keys = S:DeserializeValue(S:SerializeValue({ [5] = "five", [true] = "yes" }))
            print(keys["5"], keys["true"])
        "#);
        assert_eq!(out, ["3 1 true nil", "2 nil nil nil", "five yes"]);
    }

    #[test]
    fn refuses_what_it_cannot_keep() {
        let out = run(r#"
            local loop = {} loop[1] = loop
            local deep = {} for _ = 1, 100 do deep = { deep } end
            local fits = {} for _ = 1, 99 do fits = { fits } end
            local many = table.create(250001, 0)
            local enough = table.create(250000, 0)
            local ok = 0
            for _, v in { fits, enough, string.rep("x", 4 * 1024 * 1024) } do ok += if pcall(S.SerializeValue, S, v) then 1 else 0 end
            local refused = 0
            for _, v in { loop, deep, many, string.rep("x", 4 * 1024 * 1024 + 1), workspace, print, { workspace }, DateTime.now(), Enum.Material, Content.none } do
                refused += if pcall(S.SerializeValue, S, v) then 0 else 1
            end
            print(ok, refused, pcall(S.SerializeValue, S, nil))
            print(pcall(S.SerializeValue, S, 1, Enum.SerializationFormat.Json))
            local good = buffer.tostring(S:SerializeValue({ a = Vector3.one, b = { 1, "x" } }))
            local broken = 0
            for n = 0, #good - 1 do broken += if pcall(S.DeserializeValue, S, buffer.fromstring(good:sub(1, n))) then 0 else 1 end
            print(broken == #good, (pcall(S.DeserializeValue, S, buffer.fromstring(good .. "x"))))
        "#);
        assert_eq!(out, ["3 10 false Cannot serialize nil", "false Only Enum.SerializationFormat.Binary is supported", "true false"]);
    }
}
