select n + 1 as s, row_number() over (order by count(*)) as r from docs where n = 1 and n + 1 is not null
