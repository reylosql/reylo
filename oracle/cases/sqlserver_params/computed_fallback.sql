select id, isnull(case when id > 1 then :price end, total) as price, isnull(case when id > 1 then :other end, total) * total as squared from orders
