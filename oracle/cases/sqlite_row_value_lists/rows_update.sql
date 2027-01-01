update orders set status = r.status from :rows::rows(id integer not null, status text not null) as r where orders.id = r.id
