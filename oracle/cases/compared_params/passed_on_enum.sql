with p as (select id, status as stage from tickets), q as (select * from p union all select * from p) select id from q where stage = :s
