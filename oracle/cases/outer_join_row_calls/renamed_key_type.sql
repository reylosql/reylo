select c.id from (select 1 as customer_id, '9007199254740992'::float8 as amount) p(a, customer_id)
join bigkeys c on c.id = p.customer_id
