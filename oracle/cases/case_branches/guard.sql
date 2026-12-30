select note, jsonb_build_object('note', note) as doc,
       case when note is not null then true when paid_at is null then null end as ok
from invoices
where case when note is not null then true when paid_at is null then null end
