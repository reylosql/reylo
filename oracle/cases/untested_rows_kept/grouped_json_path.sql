select j ->> 'n' as n, count(*) as c from docs where j ->> 'n' is not null group by j ->> 'n'
