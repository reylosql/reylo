select l.doc from amounts a left join lateral (select to_jsonb(e) - 'amount_id' as doc from extras e where e.amount_id = a.id limit 1) l on true
