select st, count(*) as n, json_arrayagg(case st when 'open' then json_object('kind', st) else json_object('kind', st, 'at', paid_at) end) as every from invoices where st <> 'void' group by st
