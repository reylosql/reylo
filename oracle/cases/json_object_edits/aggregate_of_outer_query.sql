select (select to_jsonb(b) - 'qty' || jsonb_build_object('n', count(a.id)) from amounts b where b.id = 1) as doc from amounts a
