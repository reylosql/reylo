select order_id, isnull(case when n > 1 then :qty end, qty) as qty, isnull(qty * :times, 0) as twice from lines
