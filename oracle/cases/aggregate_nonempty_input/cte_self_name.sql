with customers (id) as (select id from customers) select sum(id) as s, json_agg(id) as j from customers
