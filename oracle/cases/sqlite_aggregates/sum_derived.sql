select x.order_id, sum(x.qty) as total from (select order_id, qty from lines) x group by x.order_id
