select at, minute, cast('12:00' as time(3)) as clock, 0 as n from codes where id = :id
union all
select :at, :minute, :clock, 1
order by n
