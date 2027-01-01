update orders o set status = r.status from :rows::rows(id int not null, status text not null) as r where o.id = r.id
