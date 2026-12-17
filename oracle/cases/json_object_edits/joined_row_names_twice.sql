select to_jsonb(s) - 'tag' as doc from (select a.id, a.tag, e.* from amounts a join extras e on e.amount_id = a.id) s
