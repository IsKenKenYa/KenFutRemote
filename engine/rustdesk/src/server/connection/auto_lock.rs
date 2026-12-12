use super::{keys, AuthConnType, BoolOption, Config, Connection, AUTHED_CONNS};

impl Connection {
    pub(super) fn starts_as_control_session(&self, conn_type: AuthConnType) -> bool {
        conn_type == AuthConnType::Remote
            && self.peer_keyboard_enabled()
            && !self.options_in_login.as_ref().is_some_and(|options| {
                options.disable_keyboard.enum_value() == Ok(BoolOption::Yes)
            })
    }

    pub(super) fn update_control_session(&self) {
        if self.is_authed_remote_conn() {
            if let Some(conn) = AUTHED_CONNS
                .lock()
                .unwrap()
                .iter_mut()
                .find(|conn| conn.conn_id == self.inner.id)
            {
                conn.is_control_session = self.peer_keyboard_enabled();
            }
        }
    }

    pub(super) fn auto_lock_on_disconnect(&self) -> bool {
        if !self.is_authed_remote_conn() {
            return false;
        }
        let enabled = Config::get_option(keys::OPTION_KFR_AUTO_LOCK_ON_DISCONNECT) == "Y";
        let mut conns = AUTHED_CONNS.lock().unwrap();
        // 在同一把锁内标记离线并统计，避免同时断开的连接都把对方算作仍在线。
        let was_control_session = conns
            .iter_mut()
            .find(|conn| conn.conn_id == self.inner.id)
            .is_some_and(|conn| std::mem::take(&mut conn.is_control_session));
        let remaining_control_sessions = conns.iter().filter(|conn| conn.is_control_session).count();
        should_auto_lock_on_disconnect(enabled, was_control_session, remaining_control_sessions)
    }
}

fn should_auto_lock_on_disconnect(
    enabled: bool,
    is_control_session: bool,
    remaining_control_sessions: usize,
) -> bool {
    enabled && is_control_session && remaining_control_sessions == 0
}

#[cfg(test)]
mod tests {
    use super::should_auto_lock_on_disconnect;

    #[test]
    fn auto_lock_requires_an_enabled_host_and_the_last_controller() {
        assert!(should_auto_lock_on_disconnect(true, true, 0));
        assert!(!should_auto_lock_on_disconnect(true, true, 1));
        assert!(!should_auto_lock_on_disconnect(false, true, 0));
        assert!(!should_auto_lock_on_disconnect(true, false, 0));
    }
}
