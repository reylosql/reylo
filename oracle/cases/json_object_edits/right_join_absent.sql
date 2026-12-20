select to_jsonb(e) - 'label' as doc from extras e right join amounts a on a.id = e.amount_id
