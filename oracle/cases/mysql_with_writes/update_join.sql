with x as (select 1 as a, 'z' as b) update t join x on t.a = x.a set t.b = x.b where t.a = :a
