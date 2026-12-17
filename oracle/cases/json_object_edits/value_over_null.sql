select jsonb_build_object('qty', a.qty) || jsonb_build_object('qty', 0) as doc from amounts a
