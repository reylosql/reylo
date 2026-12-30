select i.*, json_object('id', id, 'total', total, 'discount', discount, 'due', due) as doc
from invoices i
where id = :id
