select j->>'$.name' as n, count(*) as c from docs where j->>'$.name' is not null group by j->>'$.name' with rollup
