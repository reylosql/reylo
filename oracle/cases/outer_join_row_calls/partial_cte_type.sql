with k(tag) as (select 2 as n, 1 as customer_id)
select b.id from bigkeys b join k p on p.customer_id = b.id
