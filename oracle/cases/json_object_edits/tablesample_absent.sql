select to_jsonb(e) - 'label' as doc from amounts a left join extras e tablesample system (100) on e.amount_id = a.id
