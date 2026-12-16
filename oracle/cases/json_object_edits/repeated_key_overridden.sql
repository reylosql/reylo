select jsonb_build_object('a', 1, 'a', 2) || jsonb_build_object('a', 'x') as doc
