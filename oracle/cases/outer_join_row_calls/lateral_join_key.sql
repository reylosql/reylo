select s.id from customers p cross join lateral (
  select c.id from payments p, bigkeys c join (select 1) d on c.id = p.customer_id where p.id = 1
) s where p.id = 1
