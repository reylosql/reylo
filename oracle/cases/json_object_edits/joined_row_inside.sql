select jsonb_build_object('s', to_jsonb(s)) - 'k' as doc from (select a.id, a.tag, e.* from amounts a join extras e on e.amount_id = a.id) s
