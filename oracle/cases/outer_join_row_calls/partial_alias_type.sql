select b.id from bigkeys b join (select 2 as n, 1 as customer_id) p(tag) on p.customer_id = b.id
