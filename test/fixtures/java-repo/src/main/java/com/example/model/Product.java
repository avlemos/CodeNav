package com.example.model;

import com.example.core.BaseEntity;

/**
 * Represents a product in the catalog.
 * Uses generics for type-safe attributes.
 *
 * @param <T> the type of product attributes
 */
public class Product<T> extends BaseEntity {
    private String name;
    private T attributes;
    private Status status;
    
    /**
     * Constructor for Product.
     * @param name the product name
     * @param attributes the product attributes
     */
    public Product(String name, T attributes) {
        this.name = name;
        this.attributes = attributes;
        this.status = Status.ACTIVE;
    }
    
    /**
     * Gets the product name.
     * @return the name
     */
    public String getName() {
        return name;
    }
    
    /**
     * Gets the product attributes.
     * @return the attributes
     */
    public T getAttributes() {
        return attributes;
    }
    
    /**
     * Gets the product status.
     * @return the status
     */
    public Status getStatus() {
        return status;
    }
}
