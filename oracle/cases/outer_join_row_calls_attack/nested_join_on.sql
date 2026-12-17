select o.id, p.id as pid from orders o left join (payments p join customers c on c.id = p.customer_id) on p.customer_id = o.customer_id and p.id > 100 join customers c2 on c2.tier = p.nn
