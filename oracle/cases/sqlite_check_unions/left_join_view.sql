select o.id, v.state from orders o left join open_orders v on v.id = o.id
