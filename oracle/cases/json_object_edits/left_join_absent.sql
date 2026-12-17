select (to_jsonb(b) - 'qty') || jsonb_build_object('carried', a.id) as doc from amounts a left join amounts b on b.id = a.id + 1
