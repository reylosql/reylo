update payments set note = 'seen' where status = :s returning id
