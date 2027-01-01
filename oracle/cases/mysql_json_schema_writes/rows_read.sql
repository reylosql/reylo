insert into orders (details) select r.details from :rows::rows(details json not null) as r where r.details ->> '$.status' = 'open'
