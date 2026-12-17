select (select to_jsonb(b) from amounts b where b.id = a.id + 1) || jsonb_build_object('k', 1) as doc from amounts a
