select n + 1 as s, row_number() over w as r from docs where n = 1 and n + 1 is not null window w as (order by count(*))
