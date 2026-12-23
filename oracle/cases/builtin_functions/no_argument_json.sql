select json_build_object('snapshot', pg_current_snapshot(), 'xid', pg_current_xact_id(), 'pi', pi(), 'lsn', pg_current_wal_lsn(), 'standby', pg_is_in_recovery()) as doc
