select case when d.v is not null then d.v else 0 end as again from (select case when checksum(newid()) % 2 = 0 then id end as v from invoices) d
