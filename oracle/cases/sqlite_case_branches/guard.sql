select note, json_object('note', note) as doc,
       case when note is not null then 1 when paid_at is null then null end as ok
from invoices
where case when note is not null then 1 when paid_at is null then null end
