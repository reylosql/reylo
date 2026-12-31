insert into orders (details) select r.details from :rows::rows(details jsonb not null) as r where r.details ->> 'status' = 'open'
