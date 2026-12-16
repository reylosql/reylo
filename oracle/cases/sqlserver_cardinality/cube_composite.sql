select order_id, n, sum(qty) as q from lines where order_id = :order_id and n = :n group by cube (order_id, n)
