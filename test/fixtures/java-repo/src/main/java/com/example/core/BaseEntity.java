package com.example.core;

/**
 * Base class for all entities in the system.
 * Provides common fields and behavior.
 */
public abstract class BaseEntity {
    /** Unique identifier */
    protected Long id;
    
    /** Creation timestamp */
    protected java.time.LocalDateTime createdAt;
    
    /**
     * Gets the entity identifier.
     * @return the id
     */
    public Long getId() {
        return id;
    }
    
    /**
     * Sets the entity identifier.
     * @param id the id to set
     */
    public void setId(Long id) {
        this.id = id;
    }
}
