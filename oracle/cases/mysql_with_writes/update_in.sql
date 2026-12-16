with x as (select 1 as a) update t set b = :b where a in (select a from x)
