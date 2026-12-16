select sum(id) as s, json_agg(id) as j from customers having pg_catalog.count(*) operator(pg_catalog.>) 0
