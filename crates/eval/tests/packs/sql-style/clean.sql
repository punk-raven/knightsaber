CREATE TABLE shipment (
    shipment_id int PRIMARY KEY,
    carrier_code text NOT NULL,
    is_insured boolean NOT NULL,
    departed_at timestamptz,
    freight_kg numeric NOT NULL,
    stops int CONSTRAINT stops_range CHECK (stops BETWEEN 0 AND 12)
);

CREATE TABLE shipment_labels (
    shipment_id int NOT NULL,
    label text NOT NULL,
    PRIMARY KEY (shipment_id, label)
);

SELECT AVG(freight_kg) AS average_freight_kg
FROM shipment
WHERE freight_kg > 100;

SELECT shipment_labels.label, shipment.freight_kg
FROM shipment
JOIN shipment_labels ON shipment_labels.shipment_id = shipment.shipment_id;

WITH european_depots AS (
    SELECT depots.depot_id
    FROM depots
    JOIN countries ON countries.country_id = depots.country_id
    WHERE countries.continent = 'Europe'
)
SELECT COALESCE(carriers.phone, 'none') AS shown_phone
FROM carriers
JOIN european_depots ON european_depots.depot_id = carriers.depot_id;

SELECT city, COUNT(*) AS depot_count
FROM depots
WHERE city IN ('Turin', 'Genoa', 'Milan')
GROUP BY city
HAVING COUNT(*) > 1;
