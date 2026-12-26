select
  case v.cs when 'left' then 1 when 'right' then 2 end as checked,
  case v.es when 'left' then 1 when 'right' then 2 end as labelled,
  case v.es when 'left' then jsonb_build_object('side', v.es) when 'right' then jsonb_build_object('side', v.es) end as built
from invoices i left join visits v on v.invoice_id = i.id
