select id, isnull(case when id > 1 then :price end, total) as price, total * 2 as twice from orders
