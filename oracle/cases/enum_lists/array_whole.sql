select states, jsonb_build_object('states', states) as built from invoices where states = '{open,paid}'
