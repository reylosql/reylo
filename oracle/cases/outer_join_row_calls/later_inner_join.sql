select o.id, p.id as pid from orders o left join payments p on p.id = o.id join customers c on c.tier = p.nn join customers d on d.id = p.customer_id
