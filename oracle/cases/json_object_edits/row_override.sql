select to_jsonb(a) || jsonb_build_object('qty', a.tag) as doc from amounts a
