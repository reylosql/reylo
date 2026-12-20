with k(n, customer_id) as (select '9007199254740992'::float8 as id, 1 as id)
select b.id from bigkeys b join k p(tag) on p.customer_id = b.id
