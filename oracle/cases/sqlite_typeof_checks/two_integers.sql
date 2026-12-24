select id, coalesce(price, nights) as either from stays where price >= :low or nights >= :low or :at between price and nights
