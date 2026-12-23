select o.id, s.status from orders o left join strict_orders s on s.id = o.id
