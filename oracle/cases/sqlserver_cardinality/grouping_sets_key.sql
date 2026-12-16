select id, count(*) as n from customers where id = :id group by grouping sets ((id), ())
