select o.id, min(l.qty) as least, json_object('q', min(l.qty)) as doc from orders o left join lines l on l.order_id = o.id group by o.id having count(l.qty) > 0
