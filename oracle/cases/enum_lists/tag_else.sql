select
  case when cs = 'open' then json_build_object('kind', cs) when cs = 'paid' then json_build_object('kind', cs, 'at', paid_at) else json_build_object('kind', cs, 'was', due_on) end as checked,
  case when es = 'open' then json_build_object('kind', es) when es = 'paid' then json_build_object('kind', es, 'at', paid_at) else json_build_object('kind', es, 'was', due_on) end as labelled
from invoices
