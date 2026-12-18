select p.pid from (orders o left join payments p on p.customer_id = o.customer_id and p.id > 100 join customers c on c.id = p.nn) as p(nn, ocid, pid)
