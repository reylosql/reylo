update t set b = :b where a in (select a from u)
