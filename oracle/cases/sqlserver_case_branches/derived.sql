select case when d.v is not null then d.v else 0 end as again from (select case when id > 2 then id end as v from invoices) d
