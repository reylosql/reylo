select id, count(*) as n from customers where id = :id group by id with rollup
