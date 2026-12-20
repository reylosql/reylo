select s.id from customers x cross join lateral (
  select c.id from payments p, bigkeys c join (select x.customer_id as customer_id) d on c.id = customer_id
  where p.id = 1
) s where x.id = 1
