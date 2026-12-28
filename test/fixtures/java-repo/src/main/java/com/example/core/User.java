package com.example.core;

import com.example.core.BaseEntity;
import java.util.List;
import java.util.ArrayList;

/**
 * Represents a user in the system.
 * Extends {@link BaseEntity} to inherit common fields.
 */
public class User extends BaseEntity {
    /** User's full name */
    private String name;
    
    /** User's email address */
    private String email;
    
    /** List of user roles */
    private List<String> roles;
    
    /**
     * Constructor for User.
     * @param name the user's name
     * @param email the user's email
     */
    public User(String name, String email) {
        this.name = name;
        this.email = email;
        this.roles = new ArrayList<>();
    }
    
    /**
     * Gets the user's name.
     * @return the name
     */
    public String getName() {
        return name;
    }
    
    /**
     * Adds a role to this user.
     * @param role the role to add
     */
    public void addRole(String role) {
        this.roles.add(role);
    }
    
    /**
     * Nested class for address information.
     */
    public static class Address {
        private String street;
        private String city;
        private String zipCode;
        
        public Address(String street, String city, String zipCode) {
            this.street = street;
            this.city = city;
            this.zipCode = zipCode;
        }
    }
}
