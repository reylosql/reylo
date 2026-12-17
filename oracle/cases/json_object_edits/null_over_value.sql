select jsonb_build_object('qty', 0) || jsonb_build_object('qty', a.qty) as doc from amounts a
