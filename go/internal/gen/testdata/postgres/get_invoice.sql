select *, json_build_object('id', id, 'total', total, 'discount', discount, 'due', due) as doc
from invoices
where id = :id
