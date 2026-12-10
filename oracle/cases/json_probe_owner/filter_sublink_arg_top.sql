select jsonb_build_object('xs', jsonb_agg((select docs.a)) filter (where docs.a is not null)) as j from docs
