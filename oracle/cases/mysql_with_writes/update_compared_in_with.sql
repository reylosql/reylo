with x as (select a from v where a = :id) update t set b = 'q' where a in (select a from x)
