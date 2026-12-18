select o.id, min(l.qty) as least from orders o left join lines l on l.order_id = o.id group by o.id
