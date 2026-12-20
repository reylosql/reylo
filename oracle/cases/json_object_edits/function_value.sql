select to_jsonb(u) || jsonb_build_object('a', true) as doc from generate_series(1, 3) u
