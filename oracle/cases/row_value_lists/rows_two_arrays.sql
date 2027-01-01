with kept as (insert into orders :rows::rows(tags text[] not null) returning id) insert into calls :rows::rows(tags text[] not null)
