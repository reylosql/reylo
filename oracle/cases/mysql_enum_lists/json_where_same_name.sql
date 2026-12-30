select o.id,
  (select json_arrayagg(json_object('order', o.st, 'sku', l.sku)) from json_table(o.lines_, '$[*]' columns (sku varchar(20) path '$.sku', st varchar(10) collate utf8mb4_0900_ai_ci path '$.st')) l where st = 'open') as bare,
  (select json_arrayagg(json_object('order', o.st, 'sku', l.sku)) from json_table(o.lines_, '$[*]' columns (sku varchar(20) path '$.sku', st varchar(10) collate utf8mb4_0900_ai_ci path '$.st')) l where l.st = 'open' and o.st = 'void') as named,
  (select json_arrayagg(json_object('order', o.st, 'mine', i.st)) from invoices i where i.st = 'open' and st <> 'paid' and i.id = o.id) as own
from shipments o
