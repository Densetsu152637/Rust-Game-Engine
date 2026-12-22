//! [`FakeBackend`]'s implementation of [`SteamBackend`].

use std::collections::BTreeMap;
use std::net::SocketAddr;

use super::FakeBackend;
use crate::backend::{SteamBackend, valid_cloud_name};
use crate::error::{SteamError, SteamResult};
use crate::lobby::LobbyBackend;
use crate::net::*;
use crate::types::*;
use crate::workshop::{ItemState, ItemUpdate, RequestId, UgcQuery, UgcRaw, UpdateProgress};

impl SteamBackend for FakeBackend {
    fn lobby_backend(&mut self) -> Option<&mut dyn LobbyBackend> {
        Some(self)
    }

    fn status(&self) -> SteamStatus {
        self.status.clone()
    }

    fn init(&mut self, _app_id: Option<AppId>) -> SteamStatus {
        self.record("init");
        self.status.clone()
    }

    fn run_callbacks(&mut self) -> Vec<SteamEvent> {
        self.record("run_callbacks");
        std::mem::take(&mut self.events)
    }

    fn restart_app_if_necessary(&mut self, _app_id: AppId) -> SteamResult<bool> {
        self.record("restart_app_if_necessary");
        Ok(self.restart_required)
    }

    fn auth_session_ticket(&mut self) -> SteamResult<AuthTicket> {
        self.record("auth_session_ticket");
        self.require_ready()?;
        let handle = self.next_ticket;
        self.next_ticket += 1;
        Ok(AuthTicket {
            handle,
            data: handle.to_le_bytes().to_vec(),
        })
    }

    fn cancel_auth_ticket(&mut self, handle: u32) -> SteamResult<()> {
        self.record("cancel_auth_ticket");
        self.require_ready()?;
        self.canceled_tickets.insert(handle);
        Ok(())
    }

    fn activate_overlay(&mut self, _dialog: &str) -> SteamResult<()> {
        self.record("activate_overlay");
        self.require_ready()?;
        self.events.push(SteamEvent::OverlayToggled(true));
        Ok(())
    }

    fn set_rich_presence(&mut self, key: &str, value: Option<&str>) -> SteamResult<()> {
        self.record("set_rich_presence");
        self.require_ready()?;
        match value {
            Some(v) => {
                self.rich_presence.insert(key.to_owned(), v.to_owned());
            }
            None => {
                self.rich_presence.remove(key);
            }
        }
        Ok(())
    }

    fn request_current_stats(&mut self) -> SteamResult<()> {
        self.record("request_current_stats");
        self.require_ready()?;
        self.stats_requested = true;
        Ok(())
    }

    fn achievement(&self, name: &str) -> SteamResult<bool> {
        self.require_ready()?;
        self.require_stats()?;
        self.achievements
            .get(name)
            .copied()
            .ok_or_else(|| SteamError::NotFound(name.to_owned()))
    }

    fn set_achievement(&mut self, name: &str, unlocked: bool) -> SteamResult<()> {
        self.record("set_achievement");
        self.require_ready()?;
        self.require_stats()?;
        let slot = self
            .achievements
            .get_mut(name)
            .ok_or_else(|| SteamError::NotFound(name.to_owned()))?;
        let newly = unlocked && !*slot;
        *slot = unlocked;
        if newly {
            self.events
                .push(SteamEvent::AchievementUnlocked(name.to_owned()));
        }
        Ok(())
    }

    fn stat(&self, name: &str) -> SteamResult<StatValue> {
        self.require_ready()?;
        self.require_stats()?;
        self.stats
            .get(name)
            .copied()
            .ok_or_else(|| SteamError::NotFound(name.to_owned()))
    }

    fn set_stat(&mut self, name: &str, value: StatValue) -> SteamResult<()> {
        self.record("set_stat");
        self.require_ready()?;
        self.require_stats()?;
        let slot = self
            .stats
            .get_mut(name)
            .ok_or_else(|| SteamError::NotFound(name.to_owned()))?;
        if std::mem::discriminant(slot) != std::mem::discriminant(&value) {
            return Err(SteamError::Rejected(format!(
                "stat {name} has a different type"
            )));
        }
        *slot = value;
        Ok(())
    }

    fn store_stats(&mut self) -> SteamResult<()> {
        self.record("store_stats");
        self.require_ready()?;
        self.stored_stats = self.stats.clone();
        self.stored_achievements = self.achievements.clone();
        self.events.push(SteamEvent::StatsStored);
        Ok(())
    }

    fn cloud_enabled_for_app(&self) -> SteamResult<bool> {
        self.require_ready()?;
        Ok(self.cloud_enabled)
    }

    fn cloud_enabled_for_account(&self) -> SteamResult<bool> {
        self.require_ready()?;
        Ok(self.cloud_account_enabled)
    }

    fn cloud_timestamp(&self, name: &str) -> SteamResult<i64> {
        self.require_ready()?;
        if !valid_cloud_name(name) {
            return Err(SteamError::InvalidName(name.to_owned()));
        }
        self.cloud
            .get(name)
            .map(|(_, stamp)| *stamp)
            .ok_or_else(|| SteamError::NotFound(name.to_owned()))
    }

    fn cloud_list(&self) -> SteamResult<Vec<String>> {
        self.require_ready()?;
        Ok(self.cloud.keys().cloned().collect())
    }

    fn cloud_read(&self, name: &str) -> SteamResult<Vec<u8>> {
        self.require_ready()?;
        if !valid_cloud_name(name) {
            return Err(SteamError::InvalidName(name.to_owned()));
        }
        self.cloud
            .get(name)
            .map(|(data, _)| data.clone())
            .ok_or_else(|| SteamError::NotFound(name.to_owned()))
    }

    fn cloud_write(&mut self, name: &str, data: &[u8]) -> SteamResult<()> {
        self.record("cloud_write");
        self.require_ready()?;
        if !valid_cloud_name(name) {
            return Err(SteamError::InvalidName(name.to_owned()));
        }
        if !self.cloud_enabled || !self.cloud_account_enabled {
            return Err(SteamError::CloudDisabled);
        }
        let existing = self.cloud.get(name).map_or(0, |(data, _)| data.len());
        if self.cloud_bytes() - existing + data.len() > self.cloud_quota {
            return Err(SteamError::QuotaExceeded);
        }
        self.clock += 1;
        self.cloud
            .insert(name.to_owned(), (data.to_vec(), self.clock));
        Ok(())
    }

    fn cloud_delete(&mut self, name: &str) -> SteamResult<()> {
        self.record("cloud_delete");
        self.require_ready()?;
        if !valid_cloud_name(name) {
            return Err(SteamError::InvalidName(name.to_owned()));
        }
        self.cloud
            .remove(name)
            .map(|_| ())
            .ok_or_else(|| SteamError::NotFound(name.to_owned()))
    }

    fn create_lobby(
        &mut self,
        _visibility: LobbyVisibility,
        max_members: u32,
    ) -> SteamResult<LobbyId> {
        self.record("create_lobby");
        self.require_ready()?;
        let SteamStatus::Ready { user, .. } = &self.status else {
            return Err(self.unavailable());
        };
        let owner = user.id;
        let id = LobbyId(self.next_lobby);
        self.next_lobby += 1;
        self.lobbies.insert(
            id,
            LobbyInfo {
                id,
                owner,
                members: vec![owner],
                max_members,
                data: BTreeMap::new(),
            },
        );
        self.events.push(SteamEvent::LobbyCreated(id));
        Ok(id)
    }

    fn join_lobby(&mut self, lobby: LobbyId) -> SteamResult<()> {
        self.record("join_lobby");
        self.require_ready()?;
        let SteamStatus::Ready { user, .. } = &self.status else {
            return Err(self.unavailable());
        };
        let me = user.id;
        let info = self
            .lobbies
            .get_mut(&lobby)
            .ok_or_else(|| SteamError::NotFound(format!("lobby {}", lobby.0)))?;
        if info.members.contains(&me) {
            return Ok(());
        }
        if info.members.len() >= info.max_members as usize {
            return Err(SteamError::LobbyFull);
        }
        info.members.push(me);
        self.events.push(SteamEvent::LobbyJoined(lobby));
        Ok(())
    }

    fn leave_lobby(&mut self, lobby: LobbyId) -> SteamResult<()> {
        self.record("leave_lobby");
        self.require_ready()?;
        let SteamStatus::Ready { user, .. } = &self.status else {
            return Err(self.unavailable());
        };
        let me = user.id;
        let info = self
            .lobbies
            .get_mut(&lobby)
            .ok_or_else(|| SteamError::NotFound(format!("lobby {}", lobby.0)))?;
        info.members.retain(|m| *m != me);
        if info.members.is_empty() {
            self.lobbies.remove(&lobby);
        } else if info.owner == me {
            info.owner = info.members[0];
        }
        self.events
            .push(SteamEvent::LobbyMemberLeft { lobby, user: me });
        Ok(())
    }

    fn list_lobbies(&mut self, filter: &LobbyFilter) -> SteamResult<Vec<LobbyInfo>> {
        self.record("list_lobbies");
        self.require_ready()?;
        let limit = if filter.max_results == 0 {
            usize::MAX
        } else {
            filter.max_results as usize
        };
        Ok(self
            .lobbies
            .values()
            .filter(|l| {
                filter
                    .string_equals
                    .iter()
                    .all(|(k, v)| l.data.get(k).is_some_and(|d| d == v))
            })
            .take(limit)
            .cloned()
            .collect())
    }

    fn set_lobby_data(&mut self, lobby: LobbyId, key: &str, value: &str) -> SteamResult<()> {
        self.record("set_lobby_data");
        self.require_ready()?;
        let info = self
            .lobbies
            .get_mut(&lobby)
            .ok_or_else(|| SteamError::NotFound(format!("lobby {}", lobby.0)))?;
        info.data.insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn subscribe_item(&mut self, item: WorkshopItemId) -> SteamResult<()> {
        self.record("subscribe_item");
        self.require_ready()?;
        self.subscribed.insert(item);
        if self.installed.contains_key(&item) {
            self.events.push(SteamEvent::WorkshopItemInstalled(item));
        }
        Ok(())
    }

    fn unsubscribe_item(&mut self, item: WorkshopItemId) -> SteamResult<()> {
        self.record("unsubscribe_item");
        self.require_ready()?;
        self.subscribed.remove(&item);
        Ok(())
    }

    fn subscribed_items(&self) -> SteamResult<Vec<WorkshopItemId>> {
        self.require_ready()?;
        Ok(self.subscribed.iter().copied().collect())
    }

    fn installed_item(&self, item: WorkshopItemId) -> SteamResult<Option<InstalledItem>> {
        self.require_ready()?;
        Ok(self
            .subscribed
            .contains(&item)
            .then(|| self.installed.get(&item).cloned())
            .flatten())
    }

    fn controllers(&self) -> SteamResult<Vec<ControllerId>> {
        self.require_ready()?;
        if !self.input_ready {
            // Like the real backend: no controller list before Steam Input starts.
            return Err(SteamError::Rejected(
                "Steam Input is not initialised".into(),
            ));
        }
        Ok(self.controllers.clone())
    }

    fn activate_action_set(&mut self, controller: ControllerId, set: &str) -> SteamResult<()> {
        self.record("activate_action_set");
        self.require_ready()?;
        if !self.controllers.contains(&controller) {
            return Err(SteamError::NotFound(format!("controller {}", controller.0)));
        }
        if !self.set_defs.is_empty() && !self.set_defs.contains_key(set) {
            return Err(SteamError::NotFound(format!("action set {set:?}")));
        }
        self.action_sets.insert(controller, set.to_owned());
        Ok(())
    }

    fn ugc_create_item(&mut self) -> SteamResult<RequestId> {
        self.record("ugc_create_item");
        let owner = self.user_id()?;
        let request = self.ugc.request();
        let id = self.ugc.create(owner);
        self.ugc.replies.push(UgcRaw::Created {
            request,
            result: Ok((id, false)),
        });
        Ok(request)
    }

    fn ugc_submit_item(
        &mut self,
        item: WorkshopItemId,
        update: &ItemUpdate,
    ) -> SteamResult<RequestId> {
        self.record("ugc_submit_item");
        let owner = self.user_id()?;
        let request = self.ugc.request();
        match self.ugc.catalog.get(&item) {
            Some(entry) if entry.owner == owner => {
                self.ugc.updates.insert(request, (item, update.clone(), 0));
            }
            Some(_) => self.ugc.replies.push(UgcRaw::Submitted {
                request,
                result: Err("only the owner can update an item".into()),
            }),
            None => self.ugc.replies.push(UgcRaw::Submitted {
                request,
                result: Err("no such item".into()),
            }),
        }
        Ok(request)
    }

    fn ugc_update_progress(&self, request: RequestId) -> Option<UpdateProgress> {
        self.ugc.progress(request)
    }

    fn ugc_subscribe(&mut self, item: WorkshopItemId, subscribe: bool) -> SteamResult<RequestId> {
        self.record(if subscribe {
            "ugc_subscribe"
        } else {
            "ugc_unsubscribe"
        });
        self.require_ready()?;
        let request = self.ugc.request();
        let known = self.ugc.catalog.contains_key(&item) || self.installed.contains_key(&item);
        let result = if known {
            if subscribe {
                self.subscribed.insert(item);
            } else {
                self.subscribed.remove(&item);
            }
            Ok(())
        } else {
            Err("no such item".to_owned())
        };
        self.ugc.replies.push(UgcRaw::Subscription {
            request,
            item,
            subscribed: subscribe,
            result,
        });
        Ok(request)
    }

    fn ugc_query(&mut self, query: &UgcQuery) -> SteamResult<RequestId> {
        self.record("ugc_query");
        let me = self.user_id()?;
        let request = self.ugc.request();
        let page = self.ugc.query(query, me);
        self.ugc.replies.push(UgcRaw::Queried {
            request,
            result: Ok(page),
        });
        Ok(request)
    }

    fn ugc_item_state(&self, item: WorkshopItemId) -> SteamResult<ItemState> {
        self.require_ready()?;
        let installed = self.installed.get(&item);
        Ok(ItemState {
            subscribed: self.subscribed.contains(&item),
            installed: installed.is_some(),
            needs_update: installed.is_some_and(|i| i.needs_update),
            downloading: self.ugc.downloads.contains_key(&item),
            download_pending: false,
        })
    }

    fn ugc_download(&mut self, item: WorkshopItemId, _high_priority: bool) -> SteamResult<()> {
        self.record("ugc_download");
        self.require_ready()?;
        if !self.subscribed.contains(&item) {
            return Err(SteamError::Rejected("the item is not subscribed".into()));
        }
        let polls = self.ugc.download_polls;
        self.ugc.downloads.insert(item, (polls, polls));
        Ok(())
    }

    fn ugc_download_progress(&self, item: WorkshopItemId) -> Option<(u64, u64)> {
        let (left, polls) = *self.ugc.downloads.get(&item)?;
        let total = self.installed.get(&item).map_or(100, |i| i.size_bytes);
        Some((total * u64::from(polls - left) / u64::from(polls), total))
    }

    fn ugc_forget_update(&mut self, request: RequestId) {
        self.ugc.updates.remove(&request);
    }

    fn ugc_poll(&mut self) -> Vec<UgcRaw> {
        self.ugc.step_updates();
        let mut done = Vec::new();
        for (item, (left, _)) in &mut self.ugc.downloads {
            *left = left.saturating_sub(1);
            if *left == 0 {
                done.push(*item);
            }
        }
        for item in done {
            self.ugc.downloads.remove(&item);
            let result = match self.installed.get_mut(&item) {
                Some(installed) => {
                    installed.needs_update = false;
                    Ok(())
                }
                None => Err("the item has no downloadable content".to_owned()),
            };
            if !self.ugc.silent_downloads {
                self.ugc.replies.push(UgcRaw::Downloaded { item, result });
            }
        }
        std::mem::take(&mut self.ugc.replies)
    }

    fn input_init(&mut self, _manifest: Option<&std::path::Path>) -> SteamResult<()> {
        self.record("input_init");
        self.require_ready()?;
        self.input_ready = true;
        Ok(())
    }

    fn input_run_frame(&mut self) -> SteamResult<()> {
        self.record("input_run_frame");
        self.require_ready()?;
        if self.input_ready {
            Ok(())
        } else {
            Err(SteamError::Rejected(
                "Steam Input is not initialised".into(),
            ))
        }
    }

    fn input_digital(
        &self,
        controller: ControllerId,
        action: &str,
    ) -> SteamResult<DigitalActionState> {
        self.require_ready()?;
        let active = self.action_active(controller, action);
        let down = active
            && self
                .digital
                .get(&(controller, action.to_owned()))
                .copied()
                .unwrap_or(false);
        Ok(DigitalActionState { down, active })
    }

    fn input_analog(
        &self,
        controller: ControllerId,
        action: &str,
    ) -> SteamResult<AnalogActionState> {
        self.require_ready()?;
        let active = self.action_active(controller, action);
        let (x, y) = if active {
            self.analog
                .get(&(controller, action.to_owned()))
                .copied()
                .unwrap_or((0.0, 0.0))
        } else {
            (0.0, 0.0)
        };
        Ok(AnalogActionState { x, y, active })
    }

    fn input_glyphs(
        &self,
        controller: ControllerId,
        set: &str,
        action: &str,
        _kind: InputActionKind,
    ) -> SteamResult<Vec<ActionGlyph>> {
        self.require_ready()?;
        if !self.controllers.contains(&controller) {
            return Err(SteamError::NotFound(format!("controller {}", controller.0)));
        }
        Ok(self
            .glyphs
            .get(&(set.to_owned(), action.to_owned()))
            .cloned()
            .unwrap_or_default())
    }

    fn net_init_relay(&mut self) -> SteamResult<()> {
        self.record("net_init_relay");
        self.require_ready()?;
        self.net.init_relay();
        Ok(())
    }

    fn net_relay_status(&self) -> SteamResult<RelayStatus> {
        self.require_ready()?;
        Ok(self.net.relay_status())
    }

    fn net_max_message_size(&self) -> SteamResult<usize> {
        self.require_ready()?;
        Ok(self.net.max_message())
    }

    fn net_listen_p2p(&mut self, virtual_port: i32) -> SteamResult<NetListenId> {
        self.record("net_listen_p2p");
        self.require_ready()?;
        Ok(self.net.listen_p2p(virtual_port))
    }

    fn net_listen_ip(&mut self, addr: SocketAddr) -> SteamResult<NetListenId> {
        self.record("net_listen_ip");
        self.require_ready()?;
        self.net.listen_ip(addr)
    }

    fn net_close_listen(&mut self, listen: NetListenId) -> SteamResult<()> {
        self.record("net_close_listen");
        self.require_ready()?;
        self.net.close_listen(listen)
    }

    fn net_connect_p2p(&mut self, peer: SteamId, virtual_port: i32) -> SteamResult<NetConnId> {
        self.record("net_connect_p2p");
        let SteamStatus::Ready { user, .. } = &self.status else {
            return Err(self.unavailable());
        };
        let me = user.id;
        self.net.connect_p2p(me, peer, virtual_port)
    }

    fn net_connect_ip(&mut self, addr: SocketAddr) -> SteamResult<NetConnId> {
        self.record("net_connect_ip");
        self.require_ready()?;
        Ok(self.net.connect_ip(addr))
    }

    fn net_accept(&mut self, conn: NetConnId) -> SteamResult<()> {
        self.record("net_accept");
        self.require_ready()?;
        self.net.accept(conn)
    }

    fn net_close(&mut self, conn: NetConnId, reason: &str, _linger: bool) -> SteamResult<()> {
        self.record("net_close");
        self.require_ready()?;
        self.net.close(conn, reason)
    }

    fn net_send(&mut self, conn: NetConnId, data: &[u8], flags: NetSendFlags) -> SteamResult<()> {
        self.require_ready()?;
        self.net.send(conn, data, flags)
    }

    fn net_flush(&mut self, conn: NetConnId) -> SteamResult<()> {
        self.require_ready()?;
        if self.net.conn_stats(conn).is_some() {
            Ok(())
        } else {
            Err(SteamError::ConnectionClosed)
        }
    }

    fn net_receive(&mut self, conn: NetConnId, max: usize) -> SteamResult<Vec<Vec<u8>>> {
        self.require_ready()?;
        self.net.receive(conn, max)
    }

    fn net_poll_events(&mut self) -> Vec<NetEvent> {
        self.net.poll_events()
    }

    fn net_conn_stats(&self, conn: NetConnId) -> Option<NetConnStats> {
        self.net.conn_stats(conn)
    }

    fn net_begin_auth(&mut self, user: SteamId, ticket: &[u8]) -> SteamResult<()> {
        self.record("net_begin_auth");
        self.require_ready()?;
        let valid = <[u8; 4]>::try_from(ticket)
            .map(u32::from_le_bytes)
            .is_ok_and(|h| h >= 1 && h < self.next_ticket && !self.canceled_tickets.contains(&h));
        self.net.begin_auth(user, valid)
    }

    fn net_end_auth(&mut self, user: SteamId) -> SteamResult<()> {
        self.record("net_end_auth");
        self.require_ready()?;
        self.net.end_auth(user);
        Ok(())
    }
}
