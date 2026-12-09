select n, (select count(*) from docs) as c from docs where n is not null
