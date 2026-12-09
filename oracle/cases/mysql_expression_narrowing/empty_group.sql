select n + 1 as s, count(*) as c from docs where n = 1 and n + 1 is not null
