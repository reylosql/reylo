select jsonb_build_object('k', a.tag) || jsonb_build_object('n', a.tag) as doc from amounts a
