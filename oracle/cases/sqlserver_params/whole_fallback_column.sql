with p as (select order_id, qty, isnull(case when n > 1 then :price end, price) as unit from lines) select order_id, unit * qty as line from p
