select x, count(*) as n from (select coalesce(bits) as x from masks) d where x = :x group by x
