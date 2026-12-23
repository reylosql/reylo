select iif(kind = 'card', json_object('kind', 'card', 'last4', last4), json_object('kind', 'bank', 'iban', iban)) as method, max(json_object('k', 'a'), json_object('k', 'b')) as greater from payment
