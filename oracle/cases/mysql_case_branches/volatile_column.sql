select case when v is not null then v else 0 end as again, if(v is null, 0, v) as iffed from (select if(rand() < 0.5, id, null) as v from invoices) d
