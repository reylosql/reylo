with input as (select 1 as customer_id, '9007199254740992'::float8 as amount)
select c.id from input p(a, customer_id) join bigkeys c on c.id = p.customer_id
