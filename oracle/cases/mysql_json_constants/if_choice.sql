select if(kind = 'card', json_object('kind', 'card', 'last4', last4), json_object('kind', 'bank', 'iban', iban)) as method, json_object('size', if(id = 1, 'small', 'large')) as doc from payment
