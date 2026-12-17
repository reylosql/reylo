select sum(v) as total, max(v) as highest from (select case when checksum(newid()) % 2 = 0 then total end as v from orders) as x having count(v) > 0
