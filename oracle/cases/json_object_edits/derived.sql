select d.doc from (select (to_jsonb(t) - 'qty') || jsonb_build_object('b', t.id) as doc, t.id from amounts t) d
