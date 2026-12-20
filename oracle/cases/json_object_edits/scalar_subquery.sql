select a.id, jsonb_build_object('next', (select to_jsonb(b) - 'qty' || jsonb_build_object('from', a.tag) from amounts b where b.id = a.id + 1)) as doc from amounts a
