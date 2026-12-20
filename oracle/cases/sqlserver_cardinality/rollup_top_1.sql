select top 1 id, count(*) as n from customers where id = :id group by rollup (id)
