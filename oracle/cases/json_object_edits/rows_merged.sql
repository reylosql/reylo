select (to_jsonb(a) - 'doc') || (to_jsonb(e) - 'id') as doc from amounts a join extras e on e.amount_id = a.id
