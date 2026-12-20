with x as (select a from u where n > :n) update t set b = :b where a in (select a from x) order by a limit 1
