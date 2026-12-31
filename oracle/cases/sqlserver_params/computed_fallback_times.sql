select id, isnull(case when id > 1 then :price end, total) * total as squared from orders
