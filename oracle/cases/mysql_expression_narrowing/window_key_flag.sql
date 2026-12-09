select n is null as z, row_number() over (order by count(*)) as r from docs where n = 5
