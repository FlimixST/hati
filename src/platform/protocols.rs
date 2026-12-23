#[allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables)]
#[allow(non_upper_case_globals, non_snake_case, unused_imports)]
#[allow(missing_docs, clippy::all)]
pub mod xx_hotkey_v1 {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/xx-hotkey-v1.xml");
    }
    use self::__interfaces::*;

    // Client proxies for xx_hotkey_v1 are written directly against the scanner-generated
    // interfaces because Cargo.toml does not expose the `bitflags` crate that
    // `wayland_scanner::generate_client_code!` requires for bitfield enums.
    pub mod xx_hotkey_manager_v1 {
        use std::ffi::CString;
        use std::os::unix::io::{BorrowedFd, OwnedFd};
        use std::sync::Arc;

        use wayland_client::backend::protocol::{same_interface, Argument, Interface, Message};
        use wayland_client::backend::{InvalidId, ObjectData, ObjectId, WeakBackend};
        use wayland_client::{Connection, Dispatch, DispatchError, Proxy, QueueHandle, Weak};

        use super::xx_hotkey_v1::XxHotkeyV1;

        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub struct Modifiers(u32);

        #[allow(non_upper_case_globals, dead_code)]
        impl Modifiers {
            pub const Shift: Self = Self(1);
            pub const Ctrl: Self = Self(2);
            pub const Alt: Self = Self(4);
            pub const Super: Self = Self(8);

            pub const fn empty() -> Self {
                Self(0)
            }

            pub const fn all() -> Self {
                Self(1 | 2 | 4 | 8)
            }

            pub const fn bits(&self) -> u32 {
                self.0
            }

            pub const fn from_bits(bits: u32) -> Option<Self> {
                if (bits & !Self::all().0) == 0 {
                    Some(Self(bits))
                } else {
                    None
                }
            }

            pub const fn from_bits_truncate(bits: u32) -> Self {
                Self(bits & Self::all().0)
            }

            pub const fn contains(&self, other: Self) -> bool {
                (self.0 & other.0) == other.0
            }
        }

        impl std::ops::BitOr for Modifiers {
            type Output = Self;
            fn bitor(self, rhs: Self) -> Self {
                Self(self.0 | rhs.0)
            }
        }

        impl std::ops::BitOrAssign for Modifiers {
            fn bitor_assign(&mut self, rhs: Self) {
                self.0 |= rhs.0;
            }
        }

        impl std::ops::BitAnd for Modifiers {
            type Output = Self;
            fn bitand(self, rhs: Self) -> Self {
                Self(self.0 & rhs.0)
            }
        }

        impl TryFrom<u32> for Modifiers {
            type Error = ();
            fn try_from(val: u32) -> Result<Self, ()> {
                Self::from_bits(val).ok_or(())
            }
        }

        impl From<Modifiers> for u32 {
            fn from(val: Modifiers) -> u32 {
                val.bits()
            }
        }

        #[derive(Debug)]
        pub enum Request<'a> {
            Destroy,
            SetAppId { app_id: String },
            CreateHotkey,
            #[doc(hidden)]
            _Marker(std::marker::PhantomData<&'a ()>),
        }

        #[derive(Debug)]
        pub enum Event {}

        #[derive(Debug, Clone)]
        pub struct XxHotkeyManagerV1 {
            id: ObjectId,
            version: u32,
            data: Option<Arc<dyn ObjectData>>,
            backend: WeakBackend,
        }

        impl PartialEq for XxHotkeyManagerV1 {
            fn eq(&self, other: &Self) -> bool {
                self.id == other.id
            }
        }
        impl Eq for XxHotkeyManagerV1 {}

        impl PartialEq<Weak<Self>> for XxHotkeyManagerV1 {
            fn eq(&self, other: &Weak<Self>) -> bool {
                self.id == other.id()
            }
        }

        impl std::borrow::Borrow<ObjectId> for XxHotkeyManagerV1 {
            fn borrow(&self) -> &ObjectId {
                &self.id
            }
        }

        impl std::hash::Hash for XxHotkeyManagerV1 {
            fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
                self.id.hash(state);
            }
        }

        impl Proxy for XxHotkeyManagerV1 {
            type Request<'request> = Request<'request>;
            type Event = Event;

            fn interface() -> &'static Interface {
                &super::XX_HOTKEY_MANAGER_V1_INTERFACE
            }

            fn id(&self) -> ObjectId {
                self.id.clone()
            }

            fn version(&self) -> u32 {
                self.version
            }

            fn data<U: Send + Sync + 'static>(&self) -> Option<&U> {
                self.data
                    .as_ref()
                    .and_then(|arc| arc.data_as_any().downcast_ref::<U>())
            }

            fn object_data(&self) -> Option<&Arc<dyn ObjectData>> {
                self.data.as_ref()
            }

            fn backend(&self) -> &WeakBackend {
                &self.backend
            }

            fn send_request(&self, req: Self::Request<'_>) -> Result<(), InvalidId> {
                let conn = Connection::from_backend(self.backend.upgrade().ok_or(InvalidId)?);
                let id = conn.send_request(self, req, None)?;
                debug_assert!(id.is_null());
                Ok(())
            }

            fn send_constructor<I: Proxy>(
                &self,
                req: Self::Request<'_>,
                data: Arc<dyn ObjectData>,
            ) -> Result<I, InvalidId> {
                let conn = Connection::from_backend(self.backend.upgrade().ok_or(InvalidId)?);
                let id = conn.send_request(self, req, Some(data))?;
                Proxy::from_id(&conn, id)
            }

            fn from_id(conn: &Connection, id: ObjectId) -> Result<Self, InvalidId> {
                if !same_interface(id.interface(), Self::interface()) && !id.is_null() {
                    return Err(InvalidId);
                }
                let version = conn.object_info(id.clone()).map(|i| i.version).unwrap_or(0);
                let data = conn.get_object_data(id.clone()).ok();
                let backend = conn.backend().downgrade();
                Ok(Self {
                    id,
                    version,
                    data,
                    backend,
                })
            }

            fn inert(backend: WeakBackend) -> Self {
                Self {
                    id: ObjectId::null(),
                    version: 0,
                    data: None,
                    backend,
                }
            }

            fn parse_event(
                _conn: &Connection,
                msg: Message<ObjectId, OwnedFd>,
            ) -> Result<(Self, Self::Event), DispatchError> {
                Err(DispatchError::BadMessage {
                    sender_id: msg.sender_id,
                    interface: Self::interface().name,
                    opcode: msg.opcode,
                })
            }

            fn write_request<'a>(
                &self,
                _conn: &Connection,
                msg: Self::Request<'a>,
            ) -> Result<(Message<ObjectId, BorrowedFd<'a>>, Option<(&'static Interface, u32)>), InvalidId>
            {
                match msg {
                    Request::Destroy => Ok((
                        Message {
                            sender_id: self.id.clone(),
                            opcode: 0,
                            args: std::iter::empty().collect(),
                        },
                        None,
                    )),
                    Request::SetAppId { app_id } => {
                        let cstr = CString::new(app_id).unwrap_or_default();
                        Ok((
                            Message {
                                sender_id: self.id.clone(),
                                opcode: 1,
                                args: [Argument::Str(Some(Box::new(cstr)))].into_iter().collect(),
                            },
                            None,
                        ))
                    }
                    Request::CreateHotkey => Ok((
                        Message {
                            sender_id: self.id.clone(),
                            opcode: 2,
                            args: [Argument::NewId(ObjectId::null())].into_iter().collect(),
                        },
                        Some((XxHotkeyV1::interface(), self.version)),
                    )),
                    Request::_Marker(_) => unreachable!(),
                }
            }
        }

        impl XxHotkeyManagerV1 {
            pub fn destroy(&self) {
                let _ = self.send_request(Request::Destroy);
            }

            pub fn set_app_id(&self, app_id: String) {
                let _ = self.send_request(Request::SetAppId { app_id });
            }

            pub fn create_hotkey<U: Send + Sync + 'static, D: Dispatch<XxHotkeyV1, U> + 'static>(
                &self,
                qh: &QueueHandle<D>,
                udata: U,
            ) -> XxHotkeyV1 {
                self.send_constructor(Request::CreateHotkey, qh.make_data::<XxHotkeyV1, U>(udata))
                    .unwrap_or_else(|_| XxHotkeyV1::inert(self.backend.clone()))
            }
        }
    }

    pub mod xx_hotkey_v1 {
        use std::ffi::CString;
        use std::os::unix::io::{BorrowedFd, OwnedFd};
        use std::sync::Arc;

        use wayland_client::backend::protocol::{same_interface, Argument, Interface, Message};
        use wayland_client::backend::{InvalidId, ObjectData, ObjectId, WeakBackend};
        use wayland_client::{Connection, DispatchError, Proxy, WEnum, Weak};

        use super::xx_hotkey_manager_v1::Modifiers;

        #[repr(u32)]
        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
        pub enum DenyReason {
            AlreadyBound = 0,
            NotPermitted = 1,
        }

        impl TryFrom<u32> for DenyReason {
            type Error = ();
            fn try_from(val: u32) -> Result<Self, ()> {
                match val {
                    0 => Ok(Self::AlreadyBound),
                    1 => Ok(Self::NotPermitted),
                    _ => Err(()),
                }
            }
        }

        impl From<DenyReason> for u32 {
            fn from(val: DenyReason) -> u32 {
                val as u32
            }
        }

        #[derive(Debug)]
        pub enum Request<'a> {
            Destroy,
            SetDescription { description: String },
            SetKeyTrigger { keysym: u32, modifiers: Modifiers },
            SetButtonTrigger { button: u32, modifiers: Modifiers },
            Commit,
            #[doc(hidden)]
            _Marker(std::marker::PhantomData<&'a ()>),
        }

        #[derive(Debug)]
        pub enum Event {
            Bound,
            Denied {
                reason: WEnum<DenyReason>,
                message: String,
            },
            Revoked {
                message: String,
            },
            Triggered {
                serial: u32,
                time: u32,
            },
            Released {
                serial: u32,
                time: u32,
            },
        }

        #[derive(Debug, Clone)]
        pub struct XxHotkeyV1 {
            id: ObjectId,
            version: u32,
            data: Option<Arc<dyn ObjectData>>,
            backend: WeakBackend,
        }

        impl PartialEq for XxHotkeyV1 {
            fn eq(&self, other: &Self) -> bool {
                self.id == other.id
            }
        }
        impl Eq for XxHotkeyV1 {}

        impl PartialEq<Weak<Self>> for XxHotkeyV1 {
            fn eq(&self, other: &Weak<Self>) -> bool {
                self.id == other.id()
            }
        }

        impl std::borrow::Borrow<ObjectId> for XxHotkeyV1 {
            fn borrow(&self) -> &ObjectId {
                &self.id
            }
        }

        impl std::hash::Hash for XxHotkeyV1 {
            fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
                self.id.hash(state);
            }
        }

        impl Proxy for XxHotkeyV1 {
            type Request<'request> = Request<'request>;
            type Event = Event;

            fn interface() -> &'static Interface {
                &super::XX_HOTKEY_V1_INTERFACE
            }

            fn id(&self) -> ObjectId {
                self.id.clone()
            }

            fn version(&self) -> u32 {
                self.version
            }

            fn data<U: Send + Sync + 'static>(&self) -> Option<&U> {
                self.data
                    .as_ref()
                    .and_then(|arc| arc.data_as_any().downcast_ref::<U>())
            }

            fn object_data(&self) -> Option<&Arc<dyn ObjectData>> {
                self.data.as_ref()
            }

            fn backend(&self) -> &WeakBackend {
                &self.backend
            }

            fn send_request(&self, req: Self::Request<'_>) -> Result<(), InvalidId> {
                let conn = Connection::from_backend(self.backend.upgrade().ok_or(InvalidId)?);
                let id = conn.send_request(self, req, None)?;
                debug_assert!(id.is_null());
                Ok(())
            }

            fn send_constructor<I: Proxy>(
                &self,
                req: Self::Request<'_>,
                data: Arc<dyn ObjectData>,
            ) -> Result<I, InvalidId> {
                let conn = Connection::from_backend(self.backend.upgrade().ok_or(InvalidId)?);
                let id = conn.send_request(self, req, Some(data))?;
                Proxy::from_id(&conn, id)
            }

            fn from_id(conn: &Connection, id: ObjectId) -> Result<Self, InvalidId> {
                if !same_interface(id.interface(), Self::interface()) && !id.is_null() {
                    return Err(InvalidId);
                }
                let version = conn.object_info(id.clone()).map(|i| i.version).unwrap_or(0);
                let data = conn.get_object_data(id.clone()).ok();
                let backend = conn.backend().downgrade();
                Ok(Self {
                    id,
                    version,
                    data,
                    backend,
                })
            }

            fn inert(backend: WeakBackend) -> Self {
                Self {
                    id: ObjectId::null(),
                    version: 0,
                    data: None,
                    backend,
                }
            }

            fn parse_event(
                conn: &Connection,
                msg: Message<ObjectId, OwnedFd>,
            ) -> Result<(Self, Self::Event), DispatchError> {
                let me = Self::from_id(conn, msg.sender_id.clone()).map_err(|_| {
                    DispatchError::BadMessage {
                        sender_id: msg.sender_id.clone(),
                        interface: Self::interface().name,
                        opcode: msg.opcode,
                    }
                })?;
                let mut args = msg.args.into_iter();
                let bad = || DispatchError::BadMessage {
                    sender_id: msg.sender_id.clone(),
                    interface: Self::interface().name,
                    opcode: msg.opcode,
                };
                let ev = match msg.opcode {
                    0 => Event::Bound,
                    1 => {
                        let reason = match args.next() {
                            Some(Argument::Uint(v)) => WEnum::from(v),
                            _ => return Err(bad()),
                        };
                        let message = match args.next() {
                            Some(Argument::Str(Some(s))) => s.to_string_lossy().into_owned(),
                            Some(Argument::Str(None)) => String::new(),
                            _ => return Err(bad()),
                        };
                        Event::Denied { reason, message }
                    }
                    2 => {
                        let message = match args.next() {
                            Some(Argument::Str(Some(s))) => s.to_string_lossy().into_owned(),
                            Some(Argument::Str(None)) => String::new(),
                            _ => return Err(bad()),
                        };
                        Event::Revoked { message }
                    }
                    3 => {
                        let serial = match args.next() {
                            Some(Argument::Uint(v)) => v,
                            _ => return Err(bad()),
                        };
                        let time = match args.next() {
                            Some(Argument::Uint(v)) => v,
                            _ => return Err(bad()),
                        };
                        Event::Triggered { serial, time }
                    }
                    4 => {
                        let serial = match args.next() {
                            Some(Argument::Uint(v)) => v,
                            _ => return Err(bad()),
                        };
                        let time = match args.next() {
                            Some(Argument::Uint(v)) => v,
                            _ => return Err(bad()),
                        };
                        Event::Released { serial, time }
                    }
                    _ => return Err(bad()),
                };
                Ok((me, ev))
            }

            fn write_request<'a>(
                &self,
                _conn: &Connection,
                msg: Self::Request<'a>,
            ) -> Result<(Message<ObjectId, BorrowedFd<'a>>, Option<(&'static Interface, u32)>), InvalidId>
            {
                match msg {
                    Request::Destroy => Ok((
                        Message {
                            sender_id: self.id.clone(),
                            opcode: 0,
                            args: std::iter::empty().collect(),
                        },
                        None,
                    )),
                    Request::SetDescription { description } => {
                        let cstr = CString::new(description).unwrap_or_default();
                        Ok((
                            Message {
                                sender_id: self.id.clone(),
                                opcode: 1,
                                args: [Argument::Str(Some(Box::new(cstr)))].into_iter().collect(),
                            },
                            None,
                        ))
                    }
                    // opcode 2 is set_seat (unused); opcode 3 is set_key_trigger
                    Request::SetKeyTrigger { keysym, modifiers } => Ok((
                        Message {
                            sender_id: self.id.clone(),
                            opcode: 3,
                            args: [
                                Argument::Uint(keysym),
                                Argument::Uint(modifiers.bits()),
                            ]
                            .into_iter()
                            .collect(),
                        },
                        None,
                    )),
                    Request::SetButtonTrigger { button, modifiers } => Ok((
                        Message {
                            sender_id: self.id.clone(),
                            opcode: 4,
                            args: [
                                Argument::Uint(button),
                                Argument::Uint(modifiers.bits()),
                            ]
                            .into_iter()
                            .collect(),
                        },
                        None,
                    )),
                    Request::Commit => Ok((
                        Message {
                            sender_id: self.id.clone(),
                            opcode: 5,
                            args: std::iter::empty().collect(),
                        },
                        None,
                    )),
                    Request::_Marker(_) => unreachable!(),
                }
            }
        }

        impl XxHotkeyV1 {
            pub fn destroy(&self) {
                let _ = self.send_request(Request::Destroy);
            }

            pub fn set_description(&self, description: String) {
                let _ = self.send_request(Request::SetDescription { description });
            }

            pub fn set_key_trigger(&self, keysym: u32, modifiers: Modifiers) {
                let _ = self.send_request(Request::SetKeyTrigger { keysym, modifiers });
            }

            pub fn set_button_trigger(&self, button: u32, modifiers: Modifiers) {
                let _ = self.send_request(Request::SetButtonTrigger { button, modifiers });
            }

            pub fn commit(&self) {
                let _ = self.send_request(Request::Commit);
            }
        }
    }
}

#[allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables)]
#[allow(non_upper_case_globals, non_snake_case, unused_imports)]
#[allow(missing_docs, clippy::all)]
pub mod hyprland_global_shortcuts_v1 {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/hyprland-global-shortcuts-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocols/hyprland-global-shortcuts-v1.xml");
}
