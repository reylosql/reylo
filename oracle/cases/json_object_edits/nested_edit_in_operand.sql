select jsonb_build_object('a', 1) || jsonb_build_object('b', 2) - 'a' as doc from amounts a
