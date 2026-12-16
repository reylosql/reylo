select (to_jsonb(a) - 'qty') || jsonb_build_object('a\b', a.id) as doc from amounts a
