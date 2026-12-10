select jsonb_agg(jsonb_build_object('v', docs.a)) filter (where docs.id > 0) over () as j from docs where docs.a is not null
