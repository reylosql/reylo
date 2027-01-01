insert into orders (status) select r.status from :rows::rows(status text not null) as r where r.status <> 'gone'
