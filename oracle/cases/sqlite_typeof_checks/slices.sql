select substr(guest, 1, 4) as head, substr(began, 1, 10) as day from stays where substr(room, 1, 1) = :first
