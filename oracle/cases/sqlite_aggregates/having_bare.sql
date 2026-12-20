select order_id, note, max(qty) as top from lines having count(*) > 0
